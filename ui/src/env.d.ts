// `.html` files are jq79 single-file components, imported through `jq79/vite`.
declare module "*.html" {
  import type { Component79 } from "jq79"
  const component: Component79
  export default component
}

// Stylesheets imported for their side effect (the terminal's), bundled by Vite.
declare module "*.css"
declare module "*?worker" { const WorkerConstructor: new () => Worker; export default WorkerConstructor }
