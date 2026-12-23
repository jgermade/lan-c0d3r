import { expect, it, vi } from "vitest"
import { createApi, parseStagedFile, type Fetch } from "./api"
import { dropBatch, MAX_DROP_FILE, pastePath } from "./dropFiles"

it("validates a bounded batch and quotes literal paths for both shell families", () => {
  const file = new File([new Uint8Array([0, 255])], "a file.bin")
  expect(dropBatch([file])).toEqual([file])
  expect(() => dropBatch(Array(9).fill(file))).toThrow()
  expect(() => dropBatch([{ size: MAX_DROP_FILE + 1 } as File])).toThrow()
  expect(pastePath("/tmp/a'b c", false)).toBe("'/tmp/a'\\''b c'")
  expect(pastePath("C:\\Temp\\a'b c", true)).toBe("'C:\\Temp\\a''b c'")
  expect(() => parseStagedFile({ path: "relative", size: 2 })).toThrow()
  expect(() => parseStagedFile({ path: "/tmp/bad\npath", size: 2 })).toThrow()
  expect(parseStagedFile({ path: "C:\\Temp\\sample.bin", size: 2 })).toEqual({ path: "C:\\Temp\\sample.bin", size: 2 })
})

it("sends the bytes to the named session, never automatically retries a mutation", async () => {
  const file = new File([new Uint8Array([0, 255])], "a file.bin")
  const fetcher: Fetch = vi.fn(async (_path, init) => {
    expect(init?.method).toBe("POST")
    expect(init?.redirect).toBe("manual")
    expect(init?.credentials).toBe("same-origin")
    expect(init?.headers).toHaveProperty("content-type", "application/octet-stream")
    expect(init?.headers).toHaveProperty("X-Lan-C0d3r-Filename", "a%20file.bin")
    expect(init?.body).toBe(file)
    return Response.json({path:"/tmp/lan-c0d3r-drop-sample/a file.bin",size:2})
  })
  const api = createApi(fetcher)
  expect(await api.dropFile(7, "work", file)).toEqual({path:"/tmp/lan-c0d3r-drop-sample/a file.bin",size:2})
  expect(fetcher).toHaveBeenCalledWith("/api/machines/7/sessions/work/drop", expect.anything())
  const failing: Fetch = vi.fn(async () => { throw new Error("offline") })
  await expect(createApi(failing).dropFile(7, "work", file)).rejects.toThrow("Request not confirmed")
  expect(failing).toHaveBeenCalledOnce()
  const wrong: Fetch = async () => Response.json({path:"/tmp/file",size:1})
  await expect(createApi(wrong).dropFile(7,"work",file)).rejects.toThrow("size")
})
