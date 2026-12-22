import { afterEach, expect, it, vi } from "vitest"
import {
  ACCESS_ERROR, CONNECTION_ERROR, HEALTH_TIMEOUT_MS, STATUS_TIMEOUT_MS,
  createApi, type ConnectionIssue, type Fetch,
} from "./api"
import { RETRY_INTERVAL_MS, watchRecovery } from "./reconnect"

const healthy = () => Response.json({status:"ok",version:"0.0.21"})
const unavailable = () => { throw new TypeError("network disconnected") }
const visibilityTarget = () => Object.assign(new EventTarget(), {hidden:false})
afterEach(() => vi.useRealTimers())

it("times out stalled health headers, aborts the request and retries without reloading", async () => {
  vi.useFakeTimers()
  let healthCalls = 0
  let signal: AbortSignal | null | undefined
  const api = createApi(async (path, init) => {
    if (path === "/api/machines") return unavailable()
    if (++healthCalls === 1) {
      signal = init?.signal
      return new Promise<Response>(() => {}) // a proxy that never answers
    }
    return healthy()
  })
  const states: [boolean,ConnectionIssue|null][] = []
  const stop = watchRecovery(api,(c,i)=>states.push([c,i]),new EventTarget(),visibilityTarget())
  await expect(api.listMachines()).rejects.toMatchObject({status:0})
  await vi.advanceTimersByTimeAsync(RETRY_INTERVAL_MS)
  expect(healthCalls).toBe(1)
  await vi.advanceTimersByTimeAsync(HEALTH_TIMEOUT_MS)
  expect(signal?.aborted).toBe(true)
  expect(api.connectionLost()).toBe(true)
  await vi.advanceTimersByTimeAsync(RETRY_INTERVAL_MS)
  expect(healthCalls).toBe(2)
  expect(states).toEqual([[false,"network"],[true,null]])
  expect(api.connectionLost()).toBe(false)
  stop()
})

it("also caps a stalled response body and releases a hung machine poll", async () => {
  vi.useFakeTimers()
  const signals: (AbortSignal | null | undefined)[] = []
  const api = createApi(async (_path,init) => {
    signals.push(init?.signal)
    return new Response(new ReadableStream({start(){ /* headers without a body */ }}))
  })
  const poll = api.listMachines().catch(error=>error)
  await vi.advanceTimersByTimeAsync(STATUS_TIMEOUT_MS)
  expect(await poll).toMatchObject({status:0,message:CONNECTION_ERROR})
  expect(signals[0]?.aborted).toBe(true)
  const probe = api.health().catch(error=>error)
  await vi.advanceTimersByTimeAsync(HEALTH_TIMEOUT_MS)
  expect(await probe).toMatchObject({status:0})
  expect(signals[1]?.aborted).toBe(true)
})

it("distinguishes an access redirect and never follows it as an API request", async () => {
  let access = false
  let init: RequestInit | undefined
  const api = createApi(async (_path, options) => {
    init = options
    return access ? healthy() : Response.redirect("https://dashboard.example/tunnel-auth")
  })
  const states: [boolean,ConnectionIssue|null][] = []
  api.onConnectionChange((c,i)=>states.push([c,i]))
  await expect(api.health()).rejects.toMatchObject({status:0,message:ACCESS_ERROR})
  expect(init).toMatchObject({redirect:"manual",credentials:"same-origin",cache:"no-store"})
  expect(states).toEqual([[false,"access"]])
  await expect(api.health()).rejects.toMatchObject({status:0})
  access = true
  await api.health()
  expect(states).toEqual([[false,"access"],[true,null]])
})

it("recognizes an HTML sign-in challenge, not lan-c0d3r's own coded authorization error", async () => {
  let proxy = true
  const api = createApi(async () => proxy ?
    new Response("<html><title>Sign in required</title></html>",{status:401,headers:{"content-type":"text/html"}}) :
    Response.json({error:"Sign in again",code:"signed_out"},{status:401}))
  const states: [boolean,ConnectionIssue|null][] = []
  let signedOut = 0
  api.onConnectionChange((c,i)=>states.push([c,i]))
  api.onSignedOut(()=>signedOut++)
  await expect(api.listMachines()).rejects.toMatchObject({status:0,message:ACCESS_ERROR})
  expect(signedOut).toBe(0)
  proxy=false
  await expect(api.listMachines()).rejects.toMatchObject({status:401,code:"signed_out"})
  expect(signedOut).toBe(1)
  expect(states).toEqual([[false,"access"],[true,null]])
})

it("checks immediately on focus, visibility and returning online without overlapping probes", async () => {
  vi.useFakeTimers()
  let calls = 0
  let finish!: (response:Response)=>void
  const api = createApi(async path => {
    if (path !== "/api/health") return unavailable()
    calls++
    return new Promise<Response>(resolve=>{finish=resolve})
  })
  const page = new EventTarget()
  const visibility = visibilityTarget()
  const stop = watchRecovery(api,()=>{},page,visibility)
  await expect(api.listMachines()).rejects.toMatchObject({status:0})
  page.dispatchEvent(new Event("focus"))
  await vi.advanceTimersByTimeAsync(0)
  expect(calls).toBe(1)
  page.dispatchEvent(new Event("online"))
  visibility.dispatchEvent(new Event("visibilitychange"))
  await vi.advanceTimersByTimeAsync(0)
  expect(calls).toBe(1)
  finish(healthy())
  await vi.advanceTimersByTimeAsync(0)
  expect(api.connectionLost()).toBe(false)
  await vi.advanceTimersByTimeAsync(RETRY_INTERVAL_MS)
  expect(calls).toBe(1)
  stop()
})

it("does not let a stale request failure undo newer verified recovery", async () => {
  let rejectOld!: (reason: unknown)=>void
  let count=0
  const api=createApi(async () => {
    count++
    if (count===1) return new Promise<Response>((_,reject)=>{rejectOld=reject})
    if (count===2) return unavailable()
    return healthy()
  })
  const states:boolean[]=[]
  api.onConnectionChange(c=>states.push(c))
  const old=api.health().catch(error=>error)
  await expect(api.health()).rejects.toMatchObject({status:0})
  await api.health()
  rejectOld(new Error("stale request"))
  await old
  expect(states).toEqual([false,true])
})

it("does not replay a failed mutation while probing recovery", async()=>{
  vi.useFakeTimers()
  const calls:string[]=[]
  const fetcher:Fetch=async(path,init)=>{
    calls.push(`${init?.method} ${path}`)
    if (init?.method==="POST") return unavailable()
    return healthy()
  }
  const api=createApi(fetcher)
  const stop=watchRecovery(api,()=>{},new EventTarget(),visibilityTarget())
  await expect(api.wakeMachine(1)).rejects.toMatchObject({status:0,message:"Request not confirmed. Check its result before retrying."})
  await vi.advanceTimersByTimeAsync(RETRY_INTERVAL_MS)
  expect(calls).toEqual(["POST /api/machines/1/wake","GET /api/health"])
  stop()
})
