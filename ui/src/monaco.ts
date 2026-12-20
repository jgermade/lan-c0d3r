import { editor, KeyMod, KeyCode, Uri } from "monaco-editor/esm/vs/editor/editor.api.js"
import "monaco-editor/esm/vs/editor/contrib/find/browser/findController.js"
import EditorWorker from "monaco-editor/esm/vs/editor/editor.worker.js?worker"
import "monaco-editor/esm/vs/basic-languages/javascript/javascript.contribution.js"
import "monaco-editor/esm/vs/basic-languages/typescript/typescript.contribution.js"
import "monaco-editor/esm/vs/basic-languages/shell/shell.contribution.js"
import "monaco-editor/esm/vs/basic-languages/rust/rust.contribution.js"
import "monaco-editor/esm/vs/basic-languages/go/go.contribution.js"
import "monaco-editor/esm/vs/basic-languages/python/python.contribution.js"
import "monaco-editor/esm/vs/basic-languages/html/html.contribution.js"
import "monaco-editor/esm/vs/basic-languages/css/css.contribution.js"
import "monaco-editor/esm/vs/basic-languages/markdown/markdown.contribution.js"
import "monaco-editor/esm/vs/basic-languages/yaml/yaml.contribution.js"
import "monaco-editor/esm/vs/basic-languages/sql/sql.contribution.js"
import "monaco-editor/esm/vs/basic-languages/java/java.contribution.js"
import "monaco-editor/esm/vs/basic-languages/cpp/cpp.contribution.js"
import "monaco-editor/esm/vs/basic-languages/csharp/csharp.contribution.js"
import "monaco-editor/esm/vs/basic-languages/ruby/ruby.contribution.js"
import "monaco-editor/esm/vs/basic-languages/php/php.contribution.js"
import "monaco-editor/esm/vs/basic-languages/xml/xml.contribution.js"
import "monaco-editor/esm/vs/basic-languages/dockerfile/dockerfile.contribution.js"

Object.assign(globalThis, { MonacoEnvironment: { getWorker: () => new EditorWorker() } })

export function mount(container: HTMLElement, readOnly: boolean,
  change: (path: string, dirty: boolean) => void, save: () => void) {
  const theme = getComputedStyle(container).colorScheme
  const dark = theme === "dark" || (theme !== "light" && matchMedia("(prefers-color-scheme: dark)").matches)
  const view = editor.create(container, {
    model: null, readOnly, theme: dark ? "vs-dark" : "vs", automaticLayout: true,
    minimap: { enabled: false }, fontSize: 14, scrollBeyondLastLine: false,
    links: false, contextmenu: false, padding: { top: 12 },
  })
  const buffers = new Map<string, {
    model: editor.ITextModel
    saved: number
    position: editor.ICodeEditorViewState | null
  }>()
  let active = ""
  view.addCommand(KeyMod.CtrlCmd | KeyCode.KeyS, save)
  return {
    show(path: string, text?: string) {
      const current = buffers.get(active)
      if (current) current.position = view.saveViewState()
      if (!buffers.has(path) && text !== undefined) {
        const model = editor.createModel(text, undefined, Uri.from({ scheme: "sftp", path: "/" + path }))
        const buffer = { model, saved: model.getAlternativeVersionId(), position: null }
        model.onDidChangeContent(() => change(path, buffer.saved !== model.getAlternativeVersionId()))
        buffers.set(path, buffer)
      }
      const next = buffers.get(path)!
      active = path
      view.setModel(next.model)
      view.updateOptions({ ariaLabel: path })
      if (next.position) view.restoreViewState(next.position)
      view.focus()
    },
    close(path: string) {
      if (path === active) { view.setModel(null); active = "" }
      buffers.get(path)?.model.dispose()
      buffers.delete(path)
    },
    value: () => buffers.get(active)!.model.getValue(undefined, true),
    lock: (busy: boolean) => view.updateOptions({ readOnly: readOnly || busy }),
    saved() {
      const buffer = buffers.get(active)!
      buffer.saved = buffer.model.getAlternativeVersionId()
      change(active, false)
    },
    dispose() {
      view.dispose()
      for (const buffer of buffers.values()) buffer.model.dispose()
      buffers.clear()
    },
  }
}
