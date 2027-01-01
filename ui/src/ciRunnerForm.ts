import type { CiRunnerMode, CiRunnerProvider, CiRunnerRequest, CiRunnerScope } from "./api"

/** Validate the configuration before opening step-up, without holding the code. */
export interface CiRunnerDraft {
  provider: CiRunnerProvider
  githubScope: "repository" | "organization"
  instance: string
  projectId: string
  owner: string
  repository: string
  group: string
  mode: CiRunnerMode
  context: string
  labels: string
  token: string
  application?: boolean
  trusted: boolean
}

export function prepareCiRunner(draft: CiRunnerDraft): Omit<CiRunnerRequest, "code"> {
  const { provider, githubScope, mode } = draft
  const owner = draft.owner.trim()
  const repository = draft.repository.trim()
  const instance = draft.instance.trim()
  const token = draft.token.trim()
  let scope: CiRunnerScope
  if (provider === "gitlab") {
    const project_id = Number(draft.projectId)
    if (!Number.isSafeInteger(project_id) || project_id <= 0) throw new Error("Enter a valid GitLab project ID.")
    scope = { kind: "gitlab_project", project_id }
  } else if (provider === "gitea" || provider === "forgejo") {
    if (!instance || !owner || !repository) throw new Error("Enter the HTTPS instance origin and private repository.")
    scope = { kind: provider === "gitea" ? "gitea_repository" : "forgejo_repository", instance, owner, repository }
  } else if (githubScope === "repository") {
    if (!owner || !repository) throw new Error("Enter the GitHub scope and runner group.")
    scope = { kind: "repository", owner, repository }
  } else {
    const runner_group_id = Number(draft.group)
    if (!owner || !Number.isSafeInteger(runner_group_id) || runner_group_id <= 0) throw new Error("Enter the GitHub scope and runner group.")
    scope = { kind: "organization", owner, runner_group_id }
  }
  if (!draft.trusted || (!draft.application && !token)) throw new Error("Confirm the trust boundary and enter your provider access token or connect an application.")
  return {
    config: {
      scope,
      mode,
      labels: draft.labels.split(",").map(label => label.trim()).filter(Boolean),
      docker_context: mode === "container" ? draft.context : null,
    },
    ...(draft.application ? {application:true} : {token}),
    trusted_workflows: true,
  }
}

/** Search the entire installation list before limiting the visible suggestions. */
export function matchingRepositories(rows: readonly { full_name: string }[], query: string): string[] {
  const words = query.trim().toLowerCase().split(/\s+/)
  return rows.map(row => row.full_name).filter(name => {
    const lower = name.toLowerCase()
    return words.every(word => lower.includes(word))
  })
}
