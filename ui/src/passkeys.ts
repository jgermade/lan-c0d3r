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

// Only the passkey manager needs the label. Keep the opaque user handle issued by the server.
export function passkeyUser(user: PublicKeyCredentialUserEntityJSON, email: string) {
  const name = "c0d3r:" + email.trim()
  return { ...user, name, displayName: name }
}

export async function registerPasskey(options: PublicKeyCredentialCreationOptionsJSON, email: string) {
  const publicKey = PublicKeyCredential.parseCreationOptionsFromJSON({
    ...options, user: passkeyUser(options.user, email),
  })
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
