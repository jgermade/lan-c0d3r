// The terminal and machine views must not download Monaco until a file opens.
export async function openEditor(...args: Parameters<typeof import("./monaco").mount>) {
  const { mount } = await import("./monaco")
  return mount(...args)
}
