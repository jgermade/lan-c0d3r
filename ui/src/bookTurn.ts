export function rightTurns() {
  try {
    return localStorage.getItem("lan-c0d3r.turns") === "right"
  } catch {
    return false
  }
}

interface BookPosition {
  left: number
  top: number
  width: number
  height: number
  front: boolean
  onLeft: boolean
  radius: number
  edgeColor: string
}

interface BookTurn { before: BookPosition, after: BookPosition }

const distance = 3200
const mix = (a: number, b: number, t: number) => a + (b - a) * t

// Place the three vertices *on* the two faces, rather than in the empty
// silhouette outside them: half the projected spine's top edge, a point
// below the rounded joint, then the front's top edge beyond its corner.
// The lower joint receives the vertically mirrored triangle.
export function seamCorners(turn: BookTurn, progress: number, alwaysRight = false) {
  if (progress === 0 || progress === 1) return []
  const { before, after } = turn
  const cover = before.front ? before : after
  const side = before.front ? after : before
  const t = before.front ? progress : 1 - progress
  const angle = Math.acos(1 - t)
  const left = alwaysRight || side.onLeft
  const sign = left ? 1 : -1
  const width = mix(before.width, after.width, progress)
  const height = mix(before.height, after.height, progress)
  const x = mix(before.left, after.left, progress)
  const y = mix(before.top, after.top, progress)
  const edge = Math.min(width, side.width * Math.sin(angle))
  const hinge = x + (left ? edge : width - edge)
  const frontWidth = Math.max(0, width - edge)
  const inset = (z: number) => height / 2 * (1 - 1 / (1 + z / distance))
  const spineInset = inset(side.width * Math.cos(angle)) / 2
  const afterCurve = Math.min(frontWidth, Math.max(cover.radius * 1.4, 8))
  const frontInset = frontWidth ? inset(cover.width * Math.sin(angle)) * afterCurve / frontWidth : 0
  const dip = Math.min(height / 2, cover.radius * 1.15, edge * 1.25, frontWidth * 1.25)
  const top = [[hinge - sign * edge / 2, y + spineInset], [hinge, y + dip], [hinge + sign * afterCurve, y + frontInset]]
  return [top, top.map(([px, py]) => [px, 2 * y + height - py])]
}

// A single transparent viewport snapshot is stacked above the book groups.
// Its image pair paints only the tiny seam triangles, tracking the same
// group clock; it does not fill or change the projected outline of a book.
export function seamFrames(turns: BookTurn[], width: number, height: number, alwaysRight = false): Keyframe[] {
  return Array.from({ length: 33 }, (_, i) => {
    if (i === 0 || i === 32) return { backgroundImage: "none" }
    const polygons = turns.map(turn => {
      const side = turn.before.front ? turn.after : turn.before
      return seamCorners(turn, i / 32, alwaysRight).map(points => {
        const coords = points.map(pair => pair.map(value => value.toFixed(3)).join(",")).join(" ")
        return `<polygon points="${coords}" fill="${side.edgeColor}"/>`
      }).join("")
    }).join("")
    const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${width} ${height}" preserveAspectRatio="none">${polygons}</svg>`
    return { backgroundImage: `url("data:image/svg+xml,${encodeURIComponent(svg)}")`, backgroundSize: "100% 100%", backgroundRepeat: "no-repeat" }
  })
}

let seamOverlay: HTMLElement | null = null
let seamSequence = 0

function newSeamOverlay() {
  seamOverlay?.remove()
  const overlay = document.createElement("div")
  overlay.setAttribute("aria-hidden", "true")
  Object.assign(overlay.style, { position: "fixed", inset: "0", pointerEvents: "none", zIndex: "2147483647" })
  overlay.style.viewTransitionName = `book-seams-${++seamSequence}`
  overlay.style.setProperty("view-transition-class", "book-seams")
  document.body.append(overlay)
  seamOverlay = overlay
  return overlay
}

// Both snapshots pivot around the same vertical edge. Keep their projected
// widths inside the moving box so adjacent books can slide past without gaps.
export function turnFrames(width: number, depth: number, onLeft: boolean, alwaysRight = false) {
  const left = alwaysRight || onLeft
  const sign = left ? 1 : -1
  const front: Keyframe[] = [], spine: Keyframe[] = []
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
  }
  return { front, spine }
}

function positions(stage: Element) {
  const books = new Map<string, BookPosition>()
  for (const book of stage.querySelectorAll<HTMLElement>(".book:not(.offstage)")) {
    const spine = book.querySelector(".spine")
    const { left, top, width, height } = book.getBoundingClientRect()
    books.set(book.style.viewTransitionName, {
      left, top, width, height,
      front: book.classList.contains("front"),
      onLeft: book.classList.contains("left"),
      radius: Number.parseFloat(getComputedStyle(book).borderTopLeftRadius) || 10,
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
  const overlay = newSeamOverlay()
  const overlayName = overlay.style.viewTransitionName
  const transition = document.startViewTransition({ types: ["books"], update })
  const removeOverlay = () => {
    overlay.remove()
    if (seamOverlay === overlay) seamOverlay = null
  }
  transition.finished.then(removeOverlay, removeOverlay)
  transition.ready.then(() => {
    // Use the browser's clock for the group and both faces, even on a slow frame.
    const groups = document.getAnimations().filter(a =>
      (a.effect as KeyframeEffect)?.pseudoElement?.startsWith("::view-transition-group("))
    const turns: BookTurn[] = []
    let clock: Animation | undefined
    for (const [name, next] of positions(stage)) {
      const prev = before.get(name)
      if (!prev || prev.front === next.front) continue
      const group = groups.find(a => (a.effect as KeyframeEffect).pseudoElement === `::view-transition-group(${name})`)
      if (!group?.effect) continue
      const { duration } = group.effect.getTiming()
      const easing = (group.effect as KeyframeEffect).getKeyframes()[0].easing
      const cover = next.front ? next : prev
      const side = next.front ? prev : next
      const frames = turnFrames(cover.width, side.width, side.onLeft, alwaysRight)
      turns.push({ before: prev, after: next })
      clock ??= group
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
      for (const snapshot of ["old", "new"]) {
        const front = snapshot === "old" ? prev.front : next.front
        animate(front ? frames.front : frames.spine, `::view-transition-${snapshot}(${name})`)
      }
    }
    if (clock?.effect && turns.length) {
      const { duration } = clock.effect.getTiming()
      const easing = (clock.effect as KeyframeEffect).getKeyframes()[0].easing
      const { width, height } = overlay.getBoundingClientRect()
      const animation = document.documentElement.animate(seamFrames(turns, width, height, alwaysRight), {
        pseudoElement: `::view-transition-image-pair(${overlayName})`, duration, easing, fill: "both",
      })
      if (clock.startTime !== null) animation.startTime = clock.startTime
      transition.finished.then(() => animation.cancel(), () => animation.cancel())
    }
  }, () => { /* A newer navigation skipped this turn. */ })
}
