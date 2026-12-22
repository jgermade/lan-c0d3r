import type { IntegrationRedirect } from "./api"

/** The only form POST to another origin is GitHub's official app manifest. */
export function continueIntegration(next: IntegrationRedirect): void {
  if (!next.url) return
  const url = new URL(next.url)
  if (url.protocol !== "https:" || url.username || url.password) throw new Error("Invalid authorization origin.")
  if (next.manifest) {
    if (url.origin !== "https://github.com" || url.pathname !== "/settings/apps/new") throw new Error("Invalid GitHub App authorization.")
    const form=document.createElement("form")
    form.method="post";form.action=url.href
    const input=document.createElement("input")
    input.type="hidden";input.name="manifest";input.value=JSON.stringify(next.manifest)
    form.append(input);document.body.append(form);form.submit()
  } else window.location.assign(url.href)
}
