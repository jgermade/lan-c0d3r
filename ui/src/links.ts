// Links found on a terminal's screen. The server only finds http and https
// links; the check here keeps anything else from becoming a link.

export interface LinkView {
  /** The link to open, or null if it is not http or https. */
  href: string | null
  host: string
  text: string
}

export function linkView(link: string): LinkView {
  let url: URL | null = null
  try {
    url = new URL(link)
  } catch {
    url = null
  }
  if (url && (url.protocol === "https:" || url.protocol === "http:") && url.host) {
    return { href: link, host: url.host, text: link }
  }
  return { href: null, host: "", text: link }
}
