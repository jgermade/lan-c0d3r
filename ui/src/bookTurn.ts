export function rightTurns() {
  try {
    return localStorage.getItem("lan-c0d3r.turns") === "right"
  } catch {
    return false
  }
}

// Opening plays the frames backwards, so swap the hinge to keep rotating right.
export function hingeLeft(left: boolean, opening: boolean, alwaysRight: boolean) {
  return alwaysRight ? !opening : left
}

// Both snapshots pivot around the same vertical edge. Keep their projected
// widths inside the moving box so adjacent books can slide past without gaps.
export function turnFrames(width: number, depth: number, left: boolean) {
  const sign = left ? 1 : -1
  const front: Keyframe[] = [], spine: Keyframe[] = []
  const distance = 3200
  for (let i = 0; i <= 32; i++) {
    const t = i / 32
    const angle = Math.acos(1 - t)
    const edge = depth * Math.sin(angle)
    const box = width * (1 - t) + depth * t
    // Compensate for perspective at the far corners, leaving the hinge fixed.
    const faceScale = (1 + width * Math.sin(angle) / distance) *
      (t === 1 ? 1 : (box - edge) / (width * (1 - t)))
    // Recess the spine behind the rounded cover while both sides are in view.
    // Extend its inner edge beneath the cover without moving the outer edge.
    const inset = Math.sin(2 * angle)
    const recess = 9
    const overlap = recess * inset
    const sideScale = (1 + depth * Math.cos(angle) / distance) * (1 + 2 * recess * Math.cos(angle) / depth)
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
    front.push({ ...face(width, edge, angle, faceScale, 1 - .45 * t), zIndex: 2 })
    const side = face(depth, edge - depth + overlap, angle - Math.PI / 2, sideScale, .55 + .45 * Math.sin(angle) - .12 * inset)
    spine.push({
      ...side,
      zIndex: 1,
      transform: `scaleY(${1 - .032 * inset}) ` + side.transform,
    })
  }
  return { front, spine }
}

function positions(stage: Element) {
  const books = new Map<string, { width: number, front: boolean, left: boolean }>()
  for (const book of stage.querySelectorAll<HTMLElement>(".book:not(.offstage)")) {
    books.set(book.style.viewTransitionName, {
      width: book.getBoundingClientRect().width,
      front: book.classList.contains("front"),
      left: book.classList.contains("left"),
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
      const frames = turnFrames(cover.width, side.width, hingeLeft(side.left, next.front, alwaysRight))
      for (const snapshot of ["old", "new"]) {
        const front = snapshot === "old" ? prev.front : next.front
        const animation = document.documentElement.animate(front ? frames.front : frames.spine, {
          pseudoElement: `::view-transition-${snapshot}(${name})`,
          direction: next.front ? "reverse" : "normal",
          duration, easing,
          fill: "both",
        })
        if (group.startTime !== null) animation.startTime = group.startTime
        transition.finished.then(() => animation.cancel())
      }
    }
  }, () => { /* A newer navigation skipped this turn. */ })
}
