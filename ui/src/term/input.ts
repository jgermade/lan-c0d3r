// Typing in a terminal through a real text field, which is what keyboards on
// phones know how to use: they correct, complete, dictate and swipe words by
// rewriting text that is already there. The field mirrors what was typed, and
// each change is sent as what it is for the program: erase this, type that.

import { clusters } from "./width"

/**
 * Always at the start of the field, unseen: with nothing in it, a phone's
 * keyboard does not say that the erase key was pressed.
 */
export const PAD = "\u200b".repeat(8)

export interface Change {
  erased: number
  text: string
}

/** What is in the field, and from where on the program has it on its line. */
export class Mirror {
  value = PAD
  private start = PAD.length

  /** The field has a new value; `erasing`, by an erase key. */
  change(value: string, erasing: boolean): Change {
    const before = this.value
    let same = 0
    while (same < before.length && same < value.length && before[same] === value[same]) same++
    // Not in the middle of a character.
    if (same && /[\ud800-\udbff]/.test(before[same - 1])) same--
    this.value = value
    const mine = before.slice(Math.max(this.start, same))
    const erased = mine ? clusters(mine).length : 0
    if (same >= this.start) return { erased, text: value.slice(same) }
    // Something older than this line, which only the program knows.
    const text = value.slice(Math.min(this.start, value.length))
    this.start = Math.min(this.start, value.length - text.length)
    return { erased: erased || (erasing ? 1 : 0), text }
  }

  /** The program's line is another one now: what is here no longer counts. */
  settle(): void {
    this.start = this.value.length
  }

  /** Whether the field should start again. */
  get spent(): boolean {
    return !this.value.startsWith(PAD) || this.value.length > 1000 || (this.start === this.value.length && this.value !== PAD)
  }

  clear(): void {
    this.value = PAD
    this.start = PAD.length
  }
}

export interface InputHandlers {
  type(change: Change): void
  paste(text: string): void
  /** What the keyboard is composing and is not sent yet. */
  composing(text: string): void
}

export interface Input {
  readonly field: HTMLTextAreaElement
  /** After a key that is not text: the line may have changed. */
  settle(): void
  dispose(): void
}

/** `waits`: words are not sent until they are finished (Chinese, Japanese, Korean). */
export function textInput(field: HTMLTextAreaElement, waits: boolean, handlers: InputHandlers): Input {
  const mirror = new Mirror()
  let composing = false
  let timer = 0
  for (const [name, value] of Object.entries({
    autocapitalize: "off", autocomplete: "off", autocorrect: "off", spellcheck: "false", enterkeyhint: "enter",
    "aria-label": "Terminal input", "aria-multiline": "false",
  })) field.setAttribute(name, value)

  const write = () => {
    field.value = mirror.value
    field.setSelectionRange(field.value.length, field.value.length)
  }
  const tidy = () => {
    // Changing the field under a word being composed confuses the keyboard.
    if (composing || !mirror.spent) return
    mirror.clear()
    write()
  }
  const sync = (erasing: boolean) => {
    if (field.value === mirror.value) return
    const change = mirror.change(field.value, erasing)
    const lines = change.text.split(/\r\n|\r|\n/)
    if (lines.length === 1) {
      if (change.erased || change.text) handlers.type(change)
    } else if (lines.length === 2 && !lines[1]) {
      // The Enter of a keyboard that types it.
      handlers.type({ erased: change.erased, text: `${lines[0]}\r` })
      mirror.settle()
    } else {
      if (change.erased) handlers.type({ erased: change.erased, text: "" })
      handlers.paste(change.text)
      mirror.settle()
    }
    tidy()
  }

  const onInput = (event: Event) => {
    if (composing && waits) return
    sync((event as InputEvent).inputType?.startsWith("delete") ?? false)
  }
  const onStart = () => {
    composing = true
  }
  const onUpdate = (event: CompositionEvent) => {
    if (waits) handlers.composing(event.data)
  }
  const onEnd = () => {
    composing = false
    if (waits) handlers.composing("")
    // Some browsers change the field right after this.
    clearTimeout(timer)
    timer = window.setTimeout(() => {
      if (composing) return
      sync(false)
      tidy()
    })
  }
  const onPaste = (event: ClipboardEvent) => {
    const text = event.clipboardData?.getData("text/plain")
    event.preventDefault()
    event.stopPropagation()
    if (text) handlers.paste(text)
  }
  // Dropping is the page's (`Terminal.html`).
  field.addEventListener("input", onInput)
  field.addEventListener("compositionstart", onStart)
  field.addEventListener("compositionupdate", onUpdate)
  field.addEventListener("compositionend", onEnd)
  field.addEventListener("paste", onPaste)
  write()

  return {
    field,
    settle: () => {
      mirror.settle()
      tidy()
    },
    dispose: () => clearTimeout(timer),
  }
}
