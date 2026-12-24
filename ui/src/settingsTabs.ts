import { APPEARANCE_HREF, INTEGRATIONS_HREF, SECURITY_HREF, SETTINGS_HREF, TUNNEL_HREF, UPDATES_HREF } from "./routes"

/** `icon`: a path on a 20×20 grid, stroked. */
export const SETTINGS_SECTIONS = [
  { id: "general", label: "General", href: SETTINGS_HREF,
    icon: "M3 6.5h7M14.5 6.5H17M3 13.5h2.5M10 13.5h7M10 6.5a2.25 2.25 0 1 0 4.5 0a2.25 2.25 0 1 0-4.5 0M5.5 13.5a2.25 2.25 0 1 0 4.5 0a2.25 2.25 0 1 0-4.5 0" },
  { id: "appearance", label: "Appearance", href: APPEARANCE_HREF,
    icon: "M10 2.75a7.25 7.25 0 1 0 0 14.5c1.3 0 1.75-.9 1.4-1.9-.45-1.3.3-2.35 1.7-2.35h1.65c1.5 0 2.5-1 2.5-2.75 0-4.2-3.2-7.5-7.25-7.5M6.2 10.4h.01M7.6 6.8h.01M11.6 6.1h.01M14.3 8.8h.01" },
  { id: "security", label: "Security", href: SECURITY_HREF,
    icon: "M10 2.5l6 2.25v4.5c0 3.75-2.5 6.75-6 8.25-3.5-1.5-6-4.5-6-8.25v-4.5zM7.4 9.9l1.9 1.9 3.4-3.6" },
  { id: "tunnel", label: "Tunnel", href: TUNNEL_HREF,
    icon: "M2.75 10a7.25 7.25 0 1 0 14.5 0a7.25 7.25 0 1 0-14.5 0M2.75 10h14.5M10 2.75c2 2 3 4.5 3 7.25s-1 5.25-3 7.25c-2-2-3-4.5-3-7.25s1-5.25 3-7.25" },
  { id: "integrations", label: "Integrations", href: INTEGRATIONS_HREF,
    icon: "M7 2.75v3.5M13 2.75v3.5M4.75 6.25h10.5v3.25a5.25 5.25 0 0 1-10.5 0zM10 14.75v2.5" },
  { id: "updates", label: "Updates", href: UPDATES_HREF,
    icon: "M16.5 9A6.75 6.75 0 0 0 4.4 6.2L3 7.75M3 4v3.75h3.75M3.5 11a6.75 6.75 0 0 0 12.1 2.8l1.4-1.55M17 16v-3.75h-3.75" },
] as const

/** The section a page of the app (`tabs.ts`) shows; `null` outside Settings. */
export function settingsSection(page: string): string | null {
  return SETTINGS_SECTIONS.find(section => section.href === `#/${page}`)?.id ?? null
}

/** Roving selection: a column, or a row on narrow screens, so both axes work. */
export function nextSettingsTab(current: string, key: string): string | null {
  const index = SETTINGS_SECTIONS.findIndex(section => section.id === current)
  const length = SETTINGS_SECTIONS.length
  if (index < 0) return null
  switch (key) {
    case "Home": return SETTINGS_SECTIONS[0].id
    case "End": return SETTINGS_SECTIONS[length - 1].id
    case "ArrowDown":
    case "ArrowRight": return SETTINGS_SECTIONS[(index + 1) % length].id
    case "ArrowUp":
    case "ArrowLeft": return SETTINGS_SECTIONS[(index + length - 1) % length].id
    default: return null
  }
}
