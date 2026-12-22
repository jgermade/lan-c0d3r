export function rightTurns() {
  try {
    return localStorage.getItem("lan-c0d3r.turns") === "right"
  } catch {
    return false
  }
}

// A pair of edge-colored wedges fills the leading corners of the rotating
// front. The slanted edge is shared with the projected face, so the wedges
// read as the top and bottom edges of the book, not as a second rear panel.
// They collapse with the front and vanish at either resting endpoint.
function backingFrame(width: number, depth: number, angle: number, left: boolean, t: number, color: string): Keyframe {
  if (t === 0 || t === 1) return { backgroundImage: "none" }
  const distance = 3200
  const groupWidth = width * (1 - t) + depth * t
  const spineWidth = depth * Math.sin(angle)
  const hinge = 1000 * (left ? spineWidth / groupWidth : 1 - spineWidth / groupWidth)
  const outer = left ? 1000 : 0
  const inset = 500 * (1 - 1 / (1 + width * Math.sin(angle) / distance))
  // Limit each wedge to the leading corner next to the spine instead of
  // filling the entire gap above (or below) the receding front.
  const span = Math.abs(outer - hinge)
  const cornerWidth = Math.min(span, 1000 * depth / groupWidth)
  const corner = hinge + (left ? cornerWidth : -cornerWidth)
  const cornerInset = span > 0 ? inset * cornerWidth / span : 0
  const triangle = (points: number[][]) => `<polygon points="${points.map(pair => pair.map(value => value.toFixed(3)).join(",")).join(" ")}"/>`
  const top = triangle([[hinge, 0], [corner, 0], [corner, cornerInset]])
  const bottom = triangle([[hinge, 1000], [corner, 1000], [corner, 1000 - cornerInset]])
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1000 1000" preserveAspectRatio="none"><g fill="${color}">${top}${bottom}</g></svg>`
  return { backgroundImage: `url("data:image/svg+xml,${encodeURIComponent(svg)}")`, backgroundSize: "100% 100%", backgroundRepeat: "no-repeat" }
}

// Both snapshots pivot around the same vertical edge. Keep their projected
// widths inside the moving box so adjacent books can slide past without gaps.
export function turnFrames(width: number, depth: number, onLeft: boolean, alwaysRight = false, color = "#111827") {
  const left = alwaysRight || onLeft
  const sign = left ? 1 : -1
  const front: Keyframe[] = [], spine: Keyframe[] = [], backing: Keyframe[] = []
  const distance = 3200
  for (let i = 0; i <= 32; i++) {
    const t = i / 32
    const angle = Math.acos(1 - t)
    const edge = depth * Math.sin(angle)
    const box = width * (1 - t) + depth * t
    // Compensate for perspective at the far corners, leaving the hinge fixed.
    const faceScale = (1 + width * Math.sin(angle) / distance) *
      (t === 1 ? 1 : (box - edge) / (width * (1 - t)))
    const sideScale = 1 + depth * Math.cos(angle) / distance
    const face = (size: number, offset: number, rotation: number, scale: number, shade: number) => ({
      width: size + "px",
      left: left ? "0" : "auto",
      right: left ? "auto" : "0",
      transformOrigin: (size === width) === left ? "left center" : "right center",
      transform: `translateX(${sign * offset}px) scaleX(${scale}) perspective(${distance}px) rotateY(${sign * rotation}rad)`,
      filter: `brightness(${shade})`,
      opacity: 1,
      mixBlendMode: "normal",
    })
    front.push(face(width, edge, angle, faceScale, 1 - .45 * t))
    spine.push(face(depth, edge - depth, angle - Math.PI / 2, sideScale, .55 + .45 * Math.sin(angle)))
    backing.push(backingFrame(width, depth, angle, left, t, color))
  }
  return { front, spine, backing }
}

function positions(stage: Element) {
  const books = new Map<string, { width: number, front: boolean, left: boolean, edgeColor: string }>()
  for (const book of stage.querySelectorAll<HTMLElement>(".book:not(.offstage)")) {
    const spine = book.querySelector(".spine")
    books.set(book.style.viewTransitionName, {
      width: book.getBoundingClientRect().width,
      front: book.classList.contains("front"),
      left: book.classList.contains("left"),
      edgeColor: spine ? getComputedStyle(spine).borderTopColor : "#111827",
    })
  }
  return books
}

export function turnBooks(stage: Element, update: () => Promise<void>, alwaysRight = false) {
  if (!document.startViewTransition || !CSS.supports("selector(:active-view-transition-type(books))") ||
      !matchMedia("(width > 52rem) and (prefers-reduced-motion: no-preference)").matches) {
    return update()
  }
  const before = positions(stage)
  const transition = document.startViewTransition({ types: ["books"], update })
  transition.ready.then(() => {
    // Use the browser's clock for the group and both faces, even on a slow frame.
    const groups = document.getAnimations().filter(a =>
      (a.effect as KeyframeEffect)?.pseudoElement?.startsWith("::view-transition-group("))
    for (const [name, next] of positions(stage)) {
      const prev = before.get(name)
      if (!prev || prev.front === next.front) continue
      const group = groups.find(a => (a.effect as KeyframeEffect).pseudoElement === `::view-transition-group(${name})`)
      if (!group?.effect) continue
      const { duration } = group.effect.getTiming()
      const easing = (group.effect as KeyframeEffect).getKeyframes()[0].easing
      const cover = next.front ? next : prev
      const side = next.front ? prev : next
      const frames = turnFrames(cover.width, side.width, side.left, alwaysRight, side.edgeColor)
      const animate = (keyframes: Keyframe[], pseudoElement: string) => {
        const animation = document.documentElement.animate(keyframes, {
          pseudoElement,
          direction: next.front ? "reverse" : "normal",
          duration, easing,
          fill: "both",
        })
        if (group.startTime !== null) animation.startTime = group.startTime
        transition.finished.then(() => animation.cancel(), () => animation.cancel())
      }
      animate(frames.backing, `::view-transition-image-pair(${name})`)
      for (const snapshot of ["old", "new"]) {
        const front = snapshot === "old" ? prev.front : next.front
        animate(front ? frames.front : frames.spine, `::view-transition-${snapshot}(${name})`)
      }
    }
  }, () => { /* A newer navigation skipped this turn. */ })
}
