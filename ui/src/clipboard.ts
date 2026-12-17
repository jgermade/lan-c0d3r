// Copying text. The Clipboard API exists only in secure contexts (HTTPS or
// localhost), and the gateway is reached over plain HTTP on the LAN, so
// there is a fallback: select the text in a hidden textarea and copy it.

export interface ClipboardHost {
  isSecureContext: boolean
  navigator?: { clipboard?: { writeText(text: string): Promise<void> } }
  document?: Document
}

/** Copies `text`; false if the browser would not. */
export async function copyText(text: string, host: ClipboardHost = globalThis): Promise<boolean> {
  const clipboard = host.navigator?.clipboard
  if (host.isSecureContext && clipboard) {
    try {
      await clipboard.writeText(text)
      return true
    } catch {
      // Denied: try the other way.
    }
  }
  const doc = host.document
  if (!doc) return false
  const area = doc.createElement("textarea")
  area.value = text
  area.readOnly = true
  area.style.position = "fixed"
  area.style.opacity = "0"
  doc.body.append(area)
  area.select()
  let copied = false
  try {
    copied = doc.execCommand("copy")
  } catch {
    copied = false
  }
  area.remove()
  return copied
}
