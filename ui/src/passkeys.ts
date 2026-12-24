import type { Api } from "./api"
import { deviceName } from "./auth"

/** A DNS name is essential. Registering against a different host cannot protect this origin. */
export function passkeyProblem(host: string, secure: boolean, supported: boolean): string {
  if (host.includes(":") || /^\d+\.\d+\.\d+\.\d+$/.test(host)) {
    return "Open lan-c0d3r using its DNS name instead of an IP address."
  }
  if (!secure) return "Passkeys require a secure connection with a trusted certificate."
  if (!supported) return "This browser does not support passkey requests. Try a current browser."
  return ""
}

export function browserProblem(): string {
  return passkeyProblem(location.hostname, window.isSecureContext,
    typeof window.PublicKeyCredential?.parseCreationOptionsFromJSON === "function" &&
    typeof window.PublicKeyCredential?.parseRequestOptionsFromJSON === "function" &&
    typeof window.PublicKeyCredential?.prototype.toJSON === "function")
}

// Use the label and opaque user handle supplied by the gateway unchanged.
export async function registerPasskey(options: PublicKeyCredentialCreationOptionsJSON) {
  const publicKey = PublicKeyCredential.parseCreationOptionsFromJSON(options)
  const credential = await navigator.credentials.create({ publicKey })
  if (!(credential instanceof PublicKeyCredential)) throw new Error("Passkey registration cancelled.")
  return credential.toJSON()
}

export async function assertPasskey(options: PublicKeyCredentialRequestOptionsJSON, signal?: AbortSignal) {
  const publicKey = PublicKeyCredential.parseRequestOptionsFromJSON(options)
  const credential = await navigator.credentials.get({ publicKey, signal })
  if (!(credential instanceof PublicKeyCredential)) throw new Error("Passkey verification cancelled.")
  return credential.toJSON()
}

/** Signs this browser in with a passkey, through the tunnel. */
export async function passkeySignIn(api: Pick<Api, "beginPasskeySignIn" | "passkeySignIn">) {
  const options = await api.beginPasskeySignIn()
  return api.passkeySignIn(deviceName(navigator.userAgent), await assertPasskey(options.publicKey))
}

/** What to say when the browser's prompt fails; it does not say why, or tell a refusal from a timeout. */
export function promptError(error: unknown): string {
  const name = error instanceof Error ? error.name : ""
  if (name === "NotAllowedError" || name === "AbortError") return "No passkey was used: the request was cancelled or took too long."
  if (name === "InvalidStateError") return "This device or password manager already has a passkey for lan-c0d3r."
  return error instanceof Error ? error.message : String(error)
}
