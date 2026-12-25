import { expect, it } from "vitest"
import { follow } from "./tabs"
import { parseRoute } from "./routes"
import { nextSettingsTab, SETTINGS_SECTIONS, settingsSection } from "./settingsTabs"

it("opens each section from its own address", () => {
  for (const { id, href } of SETTINGS_SECTIONS) {
    expect(settingsSection(follow([], parseRoute(href)).active)).toBe(id)
  }
  expect(settingsSection("host")).toBeNull()
  expect(settingsSection("1/work")).toBeNull()
})

it("wraps on both axes and provides Home and End for the settings tabs", () => {
  expect(nextSettingsTab("appearance", "ArrowLeft")).toBe("updates")
  expect(nextSettingsTab("updates", "ArrowRight")).toBe("appearance")
  expect(nextSettingsTab("appearance", "ArrowDown")).toBe("security")
  expect(nextSettingsTab("appearance", "ArrowUp")).toBe("updates")
  expect(nextSettingsTab("security", "ArrowRight")).toBe("tunnel")
  expect(nextSettingsTab("integrations", "ArrowLeft")).toBe("tunnel")
  expect(nextSettingsTab("security", "End")).toBe("updates")
  expect(nextSettingsTab("updates", "Home")).toBe("appearance")
  expect(nextSettingsTab("appearance", "Tab")).toBeNull()
  expect(nextSettingsTab("missing", "ArrowRight")).toBeNull()
})
