export const SETTINGS_SECTIONS = [
  { id: "general", label: "General" },
  { id: "security", label: "Security" },
  { id: "tunnel", label: "Tunnel" },
  { id: "integrations", label: "Integrations" },
  { id: "updates", label: "Updates" },
] as const

/** Roving selection for the page's TabModal-style header. */
export function nextSettingsTab(current: string, key: string): string | null {
  const index = SETTINGS_SECTIONS.findIndex(section => section.id === current)
  const length = SETTINGS_SECTIONS.length
  if (index < 0) return null
  switch (key) {
    case "Home": return SETTINGS_SECTIONS[0].id
    case "End": return SETTINGS_SECTIONS[length - 1].id
    case "ArrowRight": return SETTINGS_SECTIONS[(index + 1) % length].id
    case "ArrowLeft": return SETTINGS_SECTIONS[(index + length - 1) % length].id
    default: return null
  }
}
