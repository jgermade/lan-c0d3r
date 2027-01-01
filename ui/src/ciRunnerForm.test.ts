import { describe, expect, it } from "vitest"
import { matchingRepositories, prepareCiRunner, type CiRunnerDraft } from "./ciRunnerForm"

const draft = (changes: Partial<CiRunnerDraft> = {}): CiRunnerDraft => ({
  provider: "github", githubScope: "repository", instance: "https://git.example.test",
  projectId: "123456", owner: " repo-owner ", repository: " project ", group: "2",
  mode: "container", context: "colima", labels: "build, test, ", token: " test-token ",
  trusted: true, ...changes,
})

describe("runner configuration before step-up", () => {
  it("preserves every provider's scope and carries no OTP until confirmation", () => {
    expect(prepareCiRunner(draft()).config.scope).toEqual({ kind: "repository", owner: "repo-owner", repository: "project" })
    expect(prepareCiRunner(draft({ githubScope: "organization" })).config.scope).toEqual({ kind: "organization", owner: "repo-owner", runner_group_id: 2 })
    expect(prepareCiRunner(draft({ provider: "gitlab" })).config.scope).toEqual({ kind: "gitlab_project", project_id: 123456 })
    for (const provider of ["gitea", "forgejo"] as const) {
      expect(prepareCiRunner(draft({ provider })).config.scope).toEqual({ kind: `${provider}_repository`, instance: "https://git.example.test", owner: "repo-owner", repository: "project" })
    }
    const prepared = prepareCiRunner(draft())
    expect(prepared).not.toHaveProperty("code")
    expect(prepared.config.labels).toEqual(["build", "test"])
    expect(prepared.config.docker_context).toBe("colima")
    expect(prepareCiRunner(draft({ mode: "native" })).config.docker_context).toBeNull()
    expect(prepared.token).toBe("test-token")
    expect(prepared.trusted_workflows).toBe(true)
  })

  it("cannot reach step-up with missing trust, token, or provider fields", () => {
    for (const changes of [{ trusted: false }, { token: " " }, { repository: "" }, { provider: "gitlab", projectId: "0" }, { provider: "gitlab", projectId: "1.5" }, { provider: "forgejo", instance: "" }, { provider: "gitea", owner: "" }, { githubScope: "organization", group: "1.5" }] as Partial<CiRunnerDraft>[]) {
      expect(() => prepareCiRunner(draft(changes))).toThrow()
    }
  })
})

it("uses either an application credential or manual token, never both", () => {
  const app = prepareCiRunner(draft({application:true, token:"not-sent"}))
  expect(app.application).toBe(true)
  expect(app).not.toHaveProperty("token")
  expect(app).not.toHaveProperty("code")
  const manual = prepareCiRunner(draft({application:false}))
  expect(manual.token).toBe("test-token")
  expect(manual).not.toHaveProperty("application")
})

it("searches all private repository names by owner and project before rendering a page", () => {
  const rows = Array.from({ length: 1010 }, (_, i) => ({ full_name: "owner/repo-" + i }))
  rows.push({ full_name: "Team/Repo-1009" })
  expect(matchingRepositories(rows, "  team   1009 ")).toEqual(["Team/Repo-1009"])
  expect(matchingRepositories(rows, "REPO-1009")).toEqual(["owner/repo-1009", "Team/Repo-1009"])
  expect(matchingRepositories(rows, "missing")).toEqual([])
  expect(matchingRepositories(rows, "")).toHaveLength(rows.length)
})
