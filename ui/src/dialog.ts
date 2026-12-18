// Small progressive-enhancement helpers for native modal <dialog> elements.

/**
 * Adds a backdrop light-dismiss fallback for browsers without `dialog.closedBy`
 * (e.g. Safari). Requires both press and release outside the dialog box so
 * text-selection drags ending on the backdrop do not dismiss it.
 */
export function wireLightDismiss(dialog: HTMLDialogElement, canClose: () => boolean): () => void {
  if ("closedBy" in HTMLDialogElement.prototype) return () => undefined
  const outside = (event: PointerEvent) => {
    const rect = dialog.getBoundingClientRect()
    return (
      event.clientX < rect.left ||
      event.clientX > rect.right ||
      event.clientY < rect.top ||
      event.clientY > rect.bottom
    )
  }
  let pressedOutside = false
  const onDown = (event: PointerEvent) => {
    pressedOutside = outside(event)
  }
  const onUp = (event: PointerEvent) => {
    if (pressedOutside && outside(event) && canClose()) dialog.close()
    pressedOutside = false
  }
  dialog.addEventListener("pointerdown", onDown)
  dialog.addEventListener("pointerup", onUp)
  return () => {
    dialog.removeEventListener("pointerdown", onDown)
    dialog.removeEventListener("pointerup", onUp)
  }
}

/**
 * Waits for a closed `<dialog>`'s CSS exit transitions (including `::backdrop`)
 * to finish before running `onDone` (typically unmounting or removing the node).
 * Falls back immediately if no transitions are running, and caps wait at 400 ms.
 */
export function afterDialogClose(dialog: HTMLDialogElement | null | undefined, onDone: () => void): void {
  if (!dialog || !dialog.isConnected) {
    onDone()
    return
  }
  let done = false
  let timer: ReturnType<typeof setTimeout> | undefined
  const finish = () => {
    if (done) return
    done = true
    if (timer !== undefined) clearTimeout(timer)
    onDone()
  }
  void getComputedStyle(dialog).opacity
  const animations = typeof dialog.getAnimations === "function" ? dialog.getAnimations({ subtree: true }) : []
  if (animations.length === 0) {
    finish()
    return
  }
  timer = setTimeout(finish, 400)
  Promise.allSettled(animations.map((animation) => animation.finished)).then(finish)
}

export interface ConfirmOptions {
  title: string
  message: string
  confirmLabel?: string
  cancelLabel?: string
  danger?: boolean
}

let confirmSeq = 0

/**
 * Opens an accessible native modal `<dialog>` confirmation and resolves to
 * `true` only when the user clicks the confirm button. Replaces `window.confirm`
 * across the UI; stacks cleanly on top of any already-open modal in the top layer.
 */
export function confirmDialog({
  title,
  message,
  confirmLabel = "Confirm",
  cancelLabel = "Cancel",
  danger = false,
}: ConfirmOptions): Promise<boolean> {
  return new Promise((resolve) => {
    confirmSeq += 1
    const titleId = `lc-confirm-title-${confirmSeq}`
    const bodyId = `lc-confirm-body-${confirmSeq}`

    const dialog = document.createElement("dialog")
    dialog.className = "lc-modal narrow"
    dialog.setAttribute("closedby", "any")
    dialog.setAttribute("aria-labelledby", titleId)
    dialog.setAttribute("aria-describedby", bodyId)

    const wrap = document.createElement("div")
    wrap.className = "lc-confirm"

    const heading = document.createElement("h1")
    heading.id = titleId
    heading.textContent = title

    const body = document.createElement("p")
    body.id = bodyId
    body.textContent = message

    const actions = document.createElement("div")
    actions.className = "lc-confirm-actions"

    const cancel = document.createElement("button")
    cancel.type = "button"
    cancel.className = "btn btn-ghost"
    cancel.textContent = cancelLabel
    cancel.autofocus = true

    const confirm = document.createElement("button")
    confirm.type = "button"
    confirm.className = danger ? "btn btn-danger-solid" : "btn btn-primary"
    confirm.textContent = confirmLabel

    actions.append(cancel, confirm)
    wrap.append(heading, body, actions)
    dialog.append(wrap)
    document.body.append(dialog)

    let settled = false
    const cleanup = wireLightDismiss(dialog, () => true)
    const finish = (accepted: boolean) => {
      if (settled) return
      settled = true
      cleanup()
      resolve(accepted)
      afterDialogClose(dialog, () => dialog.remove())
    }

    cancel.addEventListener("click", () => {
      dialog.returnValue = ""
      dialog.close()
    })
    confirm.addEventListener("click", () => {
      dialog.returnValue = "confirm"
      dialog.close()
    })
    dialog.addEventListener("close", () => {
      const accepted = dialog.returnValue === "confirm"
      dialog.returnValue = ""
      finish(accepted)
    })

    dialog.showModal()
  })
}
