import { describe, expect, it } from "vitest"
import { ApiError, createApi, fetchHealth, parseHealth, parseMachine, parseResources, type Fetch } from "./api"
import { machineJson } from "./fixtures"

const jsonResponse = (body: unknown, status = 200) =>
  new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } })

/** A fetch that records each request and answers with `response`. */
function recorder(response: () => Response) {
  const seen: { input: string; method: string; headers: Headers; body: unknown }[] = []
  const fetchFn: Fetch = async (input, init) => {
    seen.push({
      input,
      method: init?.method ?? "GET",
      headers: new Headers(init?.headers),
      body: typeof init?.body === "string" ? JSON.parse(init.body) : undefined,
    })
    return response()
  }
  return { seen, fetchFn }
}

describe("parseHealth", () => {
  it("accepts a well-formed response", () => {
    expect(parseHealth({ status: "ok", version: "0.1.0" })).toEqual({ status: "ok", version: "0.1.0" })
  })

  it("rejects values that are not objects", () => {
    expect(() => parseHealth(null)).toThrow(/not a JSON object/)
    expect(() => parseHealth("ok")).toThrow(/not a JSON object/)
  })

  it("rejects missing or mistyped fields", () => {
    expect(parseHealth({ status: "ok" }).version).toBe("")
    expect(() => parseHealth({ status: "ok", version: 1 })).toThrow(/bad version/)
    expect(() => parseHealth({ status: 1, version: "0.1.0" })).toThrow(/no status/)
  })
})

describe("fetchHealth", () => {
  it("asks for JSON at /api/health", async () => {
    const { seen, fetchFn } = recorder(() => jsonResponse({ status: "ok", version: "0.1.0" }))
    const health = await fetchHealth(fetchFn)
    expect(seen[0]?.input).toBe("/api/health")
    expect(seen[0]?.headers.get("accept")).toBe("application/json")
    expect(health.version).toBe("0.1.0")
  })

  it("treats a failed health endpoint as an unavailable gateway", async () => {
    await expect(fetchHealth(async () => jsonResponse({}, 503))).rejects.toMatchObject({ status: 0 })
  })
})

describe("parseMachine", () => {
  it("accepts what the server sends", () => {
    const machine = parseMachine(machineJson({ mac: "aa:bb:cc:00:11:22", wol_port: 9 }))
    expect(machine.mac).toBe("aa:bb:cc:00:11:22")
    expect(machine.status.state).toBe("unknown")
  })

  it("names the field it did not expect", () => {
    expect(() => parseMachine(machineJson({ id: "1" }))).toThrow(/id is not a number/)
    expect(() => parseMachine(machineJson({ power_method: "magic" }))).toThrow(/power_method/)
    expect(() =>
      parseMachine(machineJson({ status: { ...machineJson().status, state: "asleep" } })),
    ).toThrow(/state is not a known state/)
    expect(() => parseMachine(machineJson({ status: undefined }))).toThrow(/status is not an object/)
  })
})

describe("createApi", () => {
  it("sends JSON bodies with the right method and path", async () => {
    const { seen, fetchFn } = recorder(() => jsonResponse(machineJson()))
    const api = createApi(fetchFn)
    const input = { name: "mac-mini-1", host: "192.168.1.20", ssh_user: "coder" }
    await api.createMachine(input)
    await api.updateMachine(1, input)
    await api.checkMachine(1)
    expect(seen.map(({ method, input }) => `${method} ${input}`)).toEqual([
      "POST /api/machines",
      "PUT /api/machines/1",
      "POST /api/machines/1/check",
    ])
    expect(seen[0]?.headers.get("content-type")).toBe("application/json")
    expect(seen[0]?.body).toEqual(input)
    expect(seen[2]?.body).toBeUndefined()
  })

  it("reads deletes and wake reports", async () => {
    const { seen, fetchFn } = recorder(() => new Response(null, { status: 204 }))
    await expect(createApi(fetchFn).deleteMachine(3)).resolves.toBeUndefined()
    expect(seen[0]?.method).toBe("DELETE")

    const report = { sent_to: ["192.168.1.255:9"], failed: [{ target: "255.255.255.255:9", error: "x" }] }
    const wake = createApi(async () => jsonResponse(report, 202))
    await expect(wake.wakeMachine(3)).resolves.toEqual(report)
  })

  it("turns error bodies into ApiErrors that name the field", async () => {
    const api = createApi(async () => jsonResponse({ error: "a name is required", field: "name" }, 422))
    const error = await api.createMachine({ name: "", host: "h", ssh_user: "u" }).catch((e) => e)
    expect(error).toBeInstanceOf(ApiError)
    expect(error).toMatchObject({ status: 422, field: "name", message: "a name is required" })
  })

  it("copes with non-JSON errors and network failures", async () => {
    const text = createApi(async () => new Response("403 Forbidden: nope", { status: 403 }))
    await expect(text.listMachines()).rejects.toMatchObject({ status: 403, field: null })

    const down = createApi(async () => {
      throw new TypeError("Failed to fetch")
    })
    await expect(down.listMachines()).rejects.toMatchObject({ status: 0, message: "the server is unreachable" })
  })
})

describe("gateway updates", () => {
  it("only sends the selected version and fresh code to install", async () => {
    const { seen, fetchFn } = recorder(() => new Response(null, { status: 204 }))
    await createApi(fetchFn).installUpdate("1.2.3", "012345")
    expect(seen[0]).toMatchObject({
      input: "/api/updates/install", method: "POST", body: { version: "1.2.3", code: "012345" },
    })
  })

  it("rejects incomplete release metadata", async () => {
    const { fetchFn } = recorder(() => jsonResponse({
      settings: { automatic: false, prerelease: false }, current: "1.0.0", ready: true,
      job: null, checked: 1, error: null, release: { version: "1.2.3" },
    }))
    await expect(createApi(fetchFn).updates()).rejects.toThrow()
  })
})

it("browses directories first and submits edits with their original revision", async () => {
  const { seen, fetchFn } = recorder(() => jsonResponse({ root: "/work", entries: [
    { name: "main.rs", directory: false }, { name: "src", directory: true },
  ] }))
  const api = createApi(fetchFn)
  const directory = await api.files(3, { session: "sh-main", root: null, path: "" })
  expect(directory.entries?.map(entry => entry.name)).toEqual(["src", "main.rs"])
  const update = { session: "sh-main", root: "/work", path: "main.rs", save: { revision: "abc", text: "new" } }
  await api.files(3, update)
  expect(seen[1]).toMatchObject({ input: "/api/machines/3/files", method: "POST", body: update })
})

it("reports a CI runner without leaking credentials, and accepts older gateways", () => {
  const runner = { state: "running_job", enabled: true, mode: "container", name: "lan-c0d3r-1-test", message: null }
  expect(parseMachine(machineJson({ ci_runner: runner })).ci_runner).toEqual(runner)
  expect(parseMachine(machineJson()).ci_runner).toBeUndefined()
  expect(() => parseMachine(machineJson({ ci_runner: { ...runner, state: "bogus" } }))).toThrow()
})

it("sends the CI credential only with the explicit enable request", async () => {
  const requests: { input: string, method?: string, body?: BodyInit | null }[] = []
  const fetcher: Fetch = async (input, init) => {
    requests.push({ input: String(input), method: init?.method, body: init?.body })
    return jsonResponse({ state: "starting", enabled: true, mode: "container", name: null, message: null })
  }
  const api = createApi(fetcher)
  await api.enableCiRunner(7, { config: { scope: { kind: "repository", owner: "owner", repository: "repo" }, mode: "container", labels: [], docker_context: "default" }, token: "fake_token_only", code: "123456", trusted_workflows: true })
  await api.disableCiRunner(7)
  expect(requests[0].input).toBe("/api/machines/7/ci")
  expect(JSON.parse(String(requests[0].body)).token).toBe("fake_token_only")
  expect(requests[1].input).toBe("/api/machines/7/ci/disable")
  expect(requests[1].body).toBeUndefined()
})

it("reports GitLab independently of GitHub and rejects unknown providers", () => {
  const runner = { state: "running_job", enabled: true, mode: "container", provider: "gitlab", name: "lan-c0d3r-1-test", message: null }
  expect(parseMachine(machineJson({ ci_runner: runner })).ci_runner).toEqual(runner)
  expect(() => parseMachine(machineJson({ ci_runner: { ...runner, provider: "unknown" } }))).toThrow()
})

it("uses a private numeric project scope for GitLab activation", async () => {
  const requests: string[] = []
  const api = createApi(async (_input, init) => {
    requests.push(String(init?.body))
    return jsonResponse({ state: "starting", enabled: true, mode: "container", provider: "gitlab", name: null, message: null })
  })
  const result = await api.enableCiRunner(7, { config: { scope: { kind: "gitlab_project", project_id: 42 }, mode: "container", labels: [], docker_context: "default" }, token: "fake_gitlab_token", code: "123456", trusted_workflows: true })
  expect(result.provider).toBe("gitlab")
  expect(JSON.parse(requests[0]).config.scope).toEqual({ kind: "gitlab_project", project_id: 42 })
})

it("reports Gitea and passes the explicit instance only on activation", async () => {
  const runner = { state: "starting", enabled: true, mode: "container", provider: "gitea", name: null, message: null }
  expect(parseMachine(machineJson({ ci_runner: runner })).ci_runner).toEqual(runner)
  const seen: string[] = []
  const api = createApi(async (_input, init) => { seen.push(String(init?.body)); return jsonResponse(runner) })
  const config = { scope: { kind: "gitea_repository" as const, instance: "https://git.example.test", owner: "owner", repository: "private" }, mode: "container" as const, labels: [], docker_context: "default" }
  await api.enableCiRunner(7,{ config, token: "fake_token_only", code: "123456", trusted_workflows: true })
  expect(JSON.parse(seen[0]).config).toEqual(config)
})

it("reports Forgejo and passes a private repository scope",async()=>{
  const runner={ state:"idle",enabled:true,mode:"container",provider:"forgejo",name:null,message:"Waiting for a matching Forgejo job" }
  expect(parseMachine(machineJson({ci_runner:runner})).ci_runner).toEqual(runner)
  const seen:string[]=[]
  const api=createApi(async(_input,init)=>{seen.push(String(init?.body));return jsonResponse(runner)})
  const config={scope:{kind:"forgejo_repository" as const,instance:"https://git.example.test",owner:"owner",repository:"private"},mode:"container" as const,labels:[],docker_context:"default"}
  await api.enableCiRunner(7,{config,token:"fake_token_only",code:"123456",trusted_workflows:true})
  expect(JSON.parse(seen[0]).config).toEqual(config)
})

describe("gateway connection notification", () => {
  it("reports one outage across requests and one verified recovery, not normal startup or SSH errors", async () => {
    let down = false
    const api = createApi(async (path) => {
      if (down) throw new TypeError("fetch failed")
      if (path.endsWith("/health")) return jsonResponse({status: "ok", version: "0.0.20"})
      if (path.endsWith("/machines")) return jsonResponse([])
      return jsonResponse({error: "SSH refused", code: "key_refused"}, 409)
    })
    const events: boolean[] = []
    const unsubscribe = api.onConnectionChange(value => events.push(value))
    await api.health()
    expect(events).toEqual([])
    down = true
    await expect(api.listMachines()).rejects.toMatchObject({status: 0})
    await expect(api.health()).rejects.toMatchObject({status: 0})
    expect(api.connectionLost()).toBe(true)
    expect(events).toEqual([false])
    down = false
    await api.health()
    await api.listMachines()
    await expect(api.getSsh(1)).rejects.toMatchObject({code: "key_refused"})
    expect(api.connectionLost()).toBe(false)
    expect(events).toEqual([false, true])
    unsubscribe()
    down = true
    await expect(api.health()).rejects.toMatchObject({status: 0})
    expect(events).toEqual([false, true])
  })

  it("does not restore connection on an older in-flight response", async () => {
    let finish!: (response: Response) => void
    let requests = 0
    const api = createApi(async () => {
      if (++requests === 1) return new Promise<Response>(resolve => { finish = resolve })
      if (requests === 2) throw new TypeError("offline")
      return jsonResponse({status: "ok", version: "0.0.20"})
    })
    const events: boolean[] = []
    api.onConnectionChange(value => events.push(value))
    const old = api.health()
    await expect(api.health()).rejects.toMatchObject({status: 0})
    finish(jsonResponse({status: "ok", version: "0.0.20"}))
    await old
    expect(events).toEqual([false])
    await api.health()
    expect(events).toEqual([false, true])
  })

  it("does not retry mutations and treats a broken response body or proxy error as a loss", async () => {
    const seen: string[] = []
    const api = createApi(async (path, init) => {
      seen.push(init?.method ?? "GET")
      if (path.endsWith("/wake")) throw new TypeError("offline after send")
      if (path.endsWith("/health")) return new Response("Bad gateway", {status: 502})
      return new Response(new ReadableStream({start(controller) { controller.error(new TypeError("stream lost")) }}))
    })
    const events: boolean[] = []
    api.onConnectionChange(value => events.push(value))
    await expect(api.wakeMachine(1)).rejects.toMatchObject({status: 0, message: "Request not confirmed. Check its result before retrying."})
    await expect(api.health()).rejects.toMatchObject({status: 0})
    await expect(api.listMachines()).rejects.toMatchObject({status: 0})
    expect(events).toEqual([false])
    expect(seen).toEqual(["POST", "GET", "GET"])
  })
})

describe("passkey display metadata", () => {
  it("keeps older credential status usable without metadata", async () => {
    const { fetchFn } = recorder(() => jsonResponse({ origin: "https://gateway.example", signedIn: true }))
    expect(await createApi(fetchFn).passkeyStatus()).toEqual({ origin: "https://gateway.example", signedIn: true, metadata: null })
  })
  it("retains enrollment hints but ignores invalid metadata", async () => {
    const metadata = { provider: "1Password", os: "macOS", registered_at: 1700000000, attachment: "platform", transports: ["internal"] }
    const { fetchFn } = recorder(() => jsonResponse({ origin: "https://gateway.example", signedIn: true, metadata }))
    expect((await createApi(fetchFn).passkeyStatus()).metadata).toEqual(metadata)
    const malformed = recorder(() => jsonResponse({ origin: "https://gateway.example", signedIn: true, metadata: { ...metadata, attachment: "invalid" } }))
    expect((await createApi(malformed.fetchFn).passkeyStatus()).metadata).toBeNull()
  })
  it("sends an optional provider label only with the registration step-up", async () => {
    const { seen, fetchFn } = recorder(() => jsonResponse({ publicKey: {} }))
    const api = createApi(fetchFn)
    await api.beginPasskey("123456", "1Password")
    expect(seen[0]?.body).toEqual({ code: "123456", provider: "1Password" })
    await api.beginPasskey("654321")
    expect(seen[1]?.body).toEqual({ code: "654321" })
  })
})

it("keeps unavailable metrics distinct from zero and checks percentage bounds", () => {
  const values = { cpu: 0, gpu: null, memory: 42, disk: 100 }
  expect(parseResources(values)).toEqual(values)
  for (const gpu of [-1, 101, undefined, "0", NaN]) {
    expect(() => parseResources({ ...values, gpu })).toThrow()
  }
})
