// Agent profiles: what a session runs instead of the login shell. The server
// checks every field; these helpers only shape the form and the previews.

import type { Capabilities, Profile, ProfileInput } from "./api"

export const PLACEHOLDERS_RULE = "{session} and {machine} stand for the session's and the machine's names"

/** `text` with the session's and the machine's names in place of their placeholders. */
export function fill(text: string, session: string, machine: string): string {
  return text.replaceAll("{session}", session).replaceAll("{machine}", machine)
}

const PLAIN_WORD = /^[A-Za-z0-9_@%+=:,./{}~-]+$/

/** A word as a POSIX shell would need it written, for display. */
export function shellWord(word: string): string {
  if (PLAIN_WORD.test(word)) return word
  return `'${word.replaceAll("'", `'\\''`)}'`
}

/** The program and its arguments as one line, for display (no shell runs it). */
export function commandLine(command: { program: string; args: string[] }): string {
  return [command.program, ...command.args].map(shellWord).join(" ")
}

/** The command a session started with `profile` runs. */
export function commandFor(profile: Profile, session: string, machine: string): string {
  return commandLine({ program: profile.program, args: profile.args.map((arg) => fill(arg, session, machine)) })
}

/**
 * How a session of `profile` can start from an earlier conversation: `pick` one
 * in the agent's own list, the folder's `last` one, or null. The server has the
 * same rules (`with_conversation_choice` in `agents.rs`).
 */
export function resumeKind(profile: Profile | null): "pick" | "last" | null {
  if (!profile) return null
  const has = (...names: string[]) => profile.args.some((arg) => names.includes(arg.split("=")[0]))
  const resumes = has("-c", "--continue", "-r", "--resume", "--conversation", "--session-id", "--new-project")
  switch (profile.builtin ?? profile.program.split("/").pop()) {
    case "codex":
      return !profile.args.length || profile.args[0].startsWith("-") ? "pick" : null
    case "claude":
    case "copilot":
      return resumes || has("--connect") ? null : "pick"
    case "agy":
    case "opencode":
      return resumes || has("-s", "--session") ? null : "last"
    default:
      return null
  }
}

/** `profile` as it runs to start from an earlier conversation. */
export function resumed(profile: Profile): Profile {
  const kind = resumeKind(profile)
  if (!kind) return profile
  const codex = (profile.builtin ?? profile.program.split("/").pop()) === "codex"
  return { ...profile, args: codex ? ["resume", ...profile.args] : [...profile.args, kind === "pick" ? "--resume" : "--continue"] }
}

/** What the profile editor holds: lists as text, one item per line. */
export interface ProfileForm {
  name: string
  program: string
  args: string
  folder: string
  env: string
  keep_awake: boolean
  login_hint: string
  remote_hint: string
}

export type ProfileField = keyof ProfileForm

export function emptyProfileForm(): ProfileForm {
  return {
    name: "",
    program: "",
    args: "",
    folder: "~/c0d3r",
    env: "",
    keep_awake: true,
    login_hint: "",
    remote_hint: "",
  }
}

export function formFromProfile(profile: Profile): ProfileForm {
  return {
    name: profile.name,
    program: profile.program,
    args: profile.args.join("\n"),
    folder: profile.folder,
    env: Object.entries(profile.env)
      .map(([name, value]) => `${name}=${value}`)
      .join("\n"),
    keep_awake: profile.keep_awake,
    login_hint: profile.login_hint,
    remote_hint: profile.remote_hint,
  }
}

const lines = (text: string) => text.split("\n").map((line) => line.replace(/\r$/, ""))

/** One argument per line, as written; blank lines are skipped. */
export function argsFromText(text: string): string[] {
  return lines(text).filter((line) => line.trim() !== "")
}

const ENV_NAME = /^[A-Za-z_][A-Za-z0-9_]{0,63}$/

/** `NAME=value` lines; blank lines are skipped. */
export function envFromText(text: string): { env: Record<string, string> } | { error: string } {
  const env: Record<string, string> = {}
  let number = 0
  for (const line of lines(text)) {
    number++
    if (line.trim() === "") continue
    const equals = line.indexOf("=")
    const name = equals < 0 ? "" : line.slice(0, equals).trim()
    if (!ENV_NAME.test(name)) {
      return { error: `line ${number}: write NAME=value, with a name of letters, digits and _` }
    }
    if (Object.hasOwn(env, name)) return { error: `${name} is set twice` }
    env[name] = line.slice(equals + 1)
  }
  return { env }
}

export type ProfileFormResult =
  | { input: ProfileInput }
  | { error: { field: ProfileField; message: string } }

export function inputFromProfileForm(form: ProfileForm): ProfileFormResult {
  const name = form.name.trim()
  if (!name) return { error: { field: "name", message: "Give the profile a name." } }
  const program = form.program.trim()
  if (!program) return { error: { field: "program", message: "Name the program it runs." } }
  const env = envFromText(form.env)
  if ("error" in env) return { error: { field: "env", message: env.error } }
  return {
    input: {
      name,
      program,
      args: argsFromText(form.args),
      folder: form.folder.trim() || "~/c0d3r",
      env: env.env,
      keep_awake: form.keep_awake,
      login_hint: form.login_hint.trim(),
      remote_hint: form.remote_hint.trim(),
    },
  }
}

/** The tools detection looks for: a profile naming one runs the path it found. */
const DETECTED = ["claude", "agy", "codex", "opencode", "copilot"] as const

/** The detected tool `profile` runs when the machine lacks it, else null. */
export function missingProgram(profile: Profile, capabilities: Capabilities | null): string | null {
  const program = DETECTED.find((name) => name === profile.program)
  if (!program || !capabilities) return null
  return capabilities.tools[program] ? null : program
}

/** Why `profile` cannot start on the machine, or null. */
export function profileBlocker(profile: Profile, capabilities: Capabilities | null): string | null {
  const missing = missingProgram(profile, capabilities)
  if (!missing) return null
  return `${missing} was not found on this machine: install it, then test the connection again (SSH, Test and detect again).`
}

/** What keeps the machine awake while `profile` runs on it. */
export function awakeNote(profile: Profile, capabilities: Capabilities | null): string {
  if (!profile.keep_awake) return "This profile does not keep the machine awake: it may sleep while the program works."
  const awake = capabilities?.keep_awake ?? null
  if (!awake) {
    return (
      "lan-c0d3r found no way to keep this machine awake, so it may sleep while the program works. " +
      "If it was detected by an older lan-c0d3r, test the connection again."
    )
  }
  if (awake.method === "caffeinate") return "caffeinate keeps the Mac awake while the program runs."
  if (awake.what === "sleep_and_idle") return "systemd-inhibit keeps the machine awake while the program runs."
  return (
    "systemd-inhibit holds off idle sleep while the program runs, but a suspend asked for on the machine " +
    "still happens: docs/machine-setup.md shows how to allow more."
  )
}

const slugify = (value: string): string =>
  value
    .toLowerCase()
    .replace(/[^a-z0-9_-]+/g, "-")
    .replace(/^[-_]+|[-_]+$/g, "")

function folderSlug(folder: string): string {
  const trimmed = folder.trim()
  if (!trimmed || trimmed === "~") return "home"
  if (trimmed === "/") return "root"
  const withoutTrailing = trimmed.replace(/\/+$/, "")
  if (withoutTrailing === "~") return "home"
  const last = withoutTrailing.split("/").pop() ?? ""
  return slugify(last) || "home"
}

/** A start for session names: `{sh,ag,cc}-<folder>` (or custom profile slug + folder). */
export function nameBase(profile: Profile | null, folder = ""): string {
  let prefix: string
  if (!profile) prefix = "sh"
  else if (profile.builtin === "agy") prefix = "ag"
  else if (profile.builtin === "claude") prefix = "cc"
  else if (profile.builtin === "codex") prefix = "cx"
  else if (profile.builtin === "opencode") prefix = "oc"
  else if (profile.builtin === "copilot") prefix = "cp"
  else prefix = slugify(profile.name).slice(0, 20).replace(/[-_]+$/, "") || "agent"

  const effectiveFolder = folder.trim() || profile?.folder || ""
  if (!effectiveFolder) return prefix
  const suffix = folderSlug(effectiveFolder)
  return `${prefix}-${suffix}`.slice(0, 34).replace(/[-_]+$/, "") || prefix
}
