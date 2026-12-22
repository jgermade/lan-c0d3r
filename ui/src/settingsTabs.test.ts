import { expect, it } from "vitest"
import { nextSettingsTab } from "./settingsTabs"

it("wraps horizontally and provides Home and End for the settings tabs", () => {
  expect(nextSettingsTab("general", "ArrowLeft")).toBe("updates")
  expect(nextSettingsTab("updates", "ArrowRight")).toBe("general")
  expect(nextSettingsTab("security", "ArrowRight")).toBe("tunnel")
  expect(nextSettingsTab("integrations", "ArrowLeft")).toBe("tunnel")
  expect(nextSettingsTab("security", "End")).toBe("updates")
  expect(nextSettingsTab("updates", "Home")).toBe("general")
  expect(nextSettingsTab("general", "Tab")).toBeNull()
  expect(nextSettingsTab("missing", "ArrowRight")).toBeNull()
})
