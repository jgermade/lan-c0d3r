import { afterEach, expect, it, vi } from "vitest"
import { createApi, ACCESS_ERROR, type Fetch } from "./api"
import { intergateRenewURL, renewIntergateAccess, RENEW_FAILURE_COOLDOWN_MS, RENEW_TIMEOUT_MS } from "./intergateRenew"

const origin = "https://coder.gate.example.test"
const dashboard = "https://gate.example.test/__intergate/renew"
const challenge = (url = dashboard) => Response.json({
  code:"intergate_access_required",renew_url:url,
},{status:401})
afterEach(()=>vi.useRealTimers())

it("only permits the exact HTTPS parent dashboard and reserved route", () => {
  expect(intergateRenewURL(dashboard, origin)).toBe(dashboard)
  expect(intergateRenewURL("https://gate.example.test:8443/__intergate/renew", "https://coder.gate.example.test:8443")).toBe("https://gate.example.test:8443/__intergate/renew")
  for (const url of [
    "https://evil.example.test/__intergate/renew",
    "https://example.test/__intergate/renew",
    "https://gate.example.test.evil.test/__intergate/renew",
    "https://gate.example.test:8443/__intergate/renew",
    "https://gate.example.test/__intergate/renew?redirect=x",
    "https://gate.example.test/__intergate/renew#token",
    "https://user@gate.example.test/__intergate/renew",
    "http://gate.example.test/__intergate/renew",
    "https://gate.example.test/other", "/__intergate/renew",
  ]) expect(intergateRenewURL(url,origin)).toBeNull()
  expect(intergateRenewURL(dashboard,"http://coder.gate.example.test")).toBeNull()
})

it("renews concurrent reads once without a disconnected transition or token in the URL", async()=>{
  const requests:{path:string,init?:RequestInit}[]=[]
  let renewed=false
  const api=createApi(async (path,init)=>{
    requests.push({path,init})
    if(path===dashboard)return Response.json({token:"fixture-handoff"})
    if(path==="/__intergate/renew"){
      renewed=true
      return new Response(null,{status:204})
    }
    if(!renewed)return challenge()
    return path==="/api/health"?Response.json({status:"ok",version:"0.0.21"}):Response.json([])
  },origin)
  const states:boolean[]=[]
  api.onConnectionChange(c=>states.push(c))
  await Promise.all([api.health(),api.listMachines()])
  expect(requests.filter(x=>x.path===dashboard)).toHaveLength(1)
  expect(requests.filter(x=>x.path==="/__intergate/renew")).toHaveLength(1)
  expect(requests.find(x=>x.path===dashboard)?.init).toMatchObject({method:"POST",mode:"cors",credentials:"include",redirect:"error",body:"{}"})
  expect(requests.find(x=>x.path==="/__intergate/renew")?.init).toMatchObject({
    method:"POST",mode:"same-origin",credentials:"same-origin",redirect:"error",body:'{"token":"fixture-handoff"}',
  })
  expect(requests.filter(x=>x.path.startsWith("/api/")).map(x=>new Headers(x.init?.headers).get("x-intergate-renew"))).toEqual(["1","1","1","1"])
  expect(requests.some(x=>x.path.includes("fixture-handoff"))).toBe(false)
  expect(states).toEqual([])
})

it("rejects an invalid dashboard URL without credentialed cross-origin traffic",async()=>{
  const paths:string[]=[]
  const api=createApi(async path=>{
    paths.push(path)
    return challenge("https://evil.test/__intergate/renew")
  },origin)
  await expect(api.health()).rejects.toMatchObject({status:0,message:ACCESS_ERROR})
  expect(paths).toEqual(["/api/health"])
})

it("backs off a failed silent renewal and leaves interactive access available", async()=>{
  vi.useFakeTimers()
  let attempted=0
  const api=createApi(async path=>{
    if(path===dashboard){attempted++;return Response.json({code:"sign_in_required"},{status:401})}
    return challenge()
  },origin)
  await expect(api.health()).rejects.toMatchObject({status:0,message:ACCESS_ERROR})
  await expect(api.health()).rejects.toMatchObject({status:0,message:ACCESS_ERROR})
  expect(attempted).toBe(1)
  await vi.advanceTimersByTimeAsync(RENEW_FAILURE_COOLDOWN_MS)
  await expect(api.health()).rejects.toMatchObject({status:0})
  expect(attempted).toBe(2)
})

it("never silently renews and replays a mutation",async()=>{
  const paths:string[]=[]
  const api=createApi(async path=>{paths.push(path);return challenge()},origin)
  await expect(api.wakeMachine(1)).rejects.toMatchObject({status:0,message:"Request not confirmed. Check its result before retrying."})
  expect(paths).toEqual(["/api/machines/1/wake"])
})

it("bounds the entire renewal handshake, including body reads",async()=>{
  vi.useFakeTimers()
  let signal:AbortSignal|null|undefined
  const fetcher:Fetch=async(_path,init)=>{
    signal=init?.signal
    return new Response(new ReadableStream({start(){}}))
  }
  const attempt=renewIntergateAccess(fetcher,dashboard,origin)
  await vi.advanceTimersByTimeAsync(RENEW_TIMEOUT_MS)
  expect(await attempt).toBe(false)
  expect(signal?.aborted).toBe(true)
})

it("does not mint grants repeatedly if a successful exchange did not restore access", async()=>{
  vi.useFakeTimers()
  let grants=0
  let exchanges=0
  const api=createApi(async path=>{
    if(path===dashboard){grants++;return Response.json({token:"fixture"})}
    if(path==="/__intergate/renew"){exchanges++;return new Response(null,{status:204})}
    return challenge()
  },origin)
  await expect(api.health()).rejects.toMatchObject({status:0,message:ACCESS_ERROR})
  await expect(api.health()).rejects.toMatchObject({status:0,message:ACCESS_ERROR})
  expect(grants).toBe(1)
  expect(exchanges).toBe(1)
})
