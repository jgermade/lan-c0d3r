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

export function mount(container: HTMLElement, path: string, text: string, readOnly: boolean,
  change: (dirty: boolean) => void, save: () => void) {
  const theme = getComputedStyle(container).colorScheme
  const dark = theme === "dark" || (theme !== "light" && matchMedia("(prefers-color-scheme: dark)").matches)
  const model = editor.createModel(text, undefined, Uri.from({ scheme: "sftp", path: "/" + path }))
  const view = editor.create(container, {
    model, readOnly, theme: dark ? "vs-dark" : "vs", automaticLayout: true,
    minimap: { enabled: false }, fontSize: 14, scrollBeyondLastLine: false,
    links: false, contextmenu: false, padding: { top: 12 }, ariaLabel: path,
  })
  let saved = model.getAlternativeVersionId()
  model.onDidChangeContent(() => change(saved !== model.getAlternativeVersionId()))
  view.addCommand(KeyMod.CtrlCmd | KeyCode.KeyS, save)
  view.focus()
  return {
    value: () => model.getValue(undefined, true),
    lock: (busy: boolean) => view.updateOptions({ readOnly: readOnly || busy }),
    saved: () => { saved = model.getAlternativeVersionId(); change(false) },
    dispose: () => { view.dispose(); model.dispose() },
  }
}
