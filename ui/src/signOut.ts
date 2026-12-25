import type { Api } from "./api"
import { confirmDialog } from "./dialog"
import { showToast } from "./toast"

/** Asks, then signs this browser out. Whether it did. */
export async function askToSignOut(api: Pick<Api, "signOut">, passkey: boolean): Promise<boolean> {
  const ok = await confirmDialog({
    title: "Sign this browser out?",
    message: passkey
      ? "Signing in again takes your passkey."
      : "Signing in again takes a code from your authenticator app.",
    confirmLabel: "Sign out",
    danger: true,
  })
  if (!ok) return false
  try {
    await api.signOut()
    return true
  } catch (error) {
    showToast((error as Error).message, { tone: "error" })
    return false
  }
}
