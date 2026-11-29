import type { DriverState } from '../../types/generated/DriverState'

export interface Point {
  x: number
  y: number
}
export interface Sample extends Point {
  time: number
}

export function position(driver: DriverState): Point | null {
  const c = driver.coordinates
  return driver.status !== 'retired' &&
    c &&
    !(c.x === 0 && c.y === 0 && c.status?.toLowerCase() === 'offtrack') &&
    c.x !== null &&
    c.y !== null &&
    Number.isFinite(c.x) &&
    Number.isFinite(c.y)
    ? { x: c.x, y: c.y }
    : null
}

export function boundingBox(points: Iterable<Point>) {
  let left = Infinity,
    right = -Infinity,
    bottom = Infinity,
    top = -Infinity
  for (const { x, y } of points) {
    if (!Number.isFinite(x) || !Number.isFinite(y)) continue
    left = Math.min(left, x)
    right = Math.max(right, x)
    bottom = Math.min(bottom, y)
    top = Math.max(top, y)
  }
  return left === Infinity ? null : { left, right, bottom, top }
}

export function projection(
  box: NonNullable<ReturnType<typeof boundingBox>>,
  width: number,
  height: number,
  padding = 28,
) {
  const dx = box.right - box.left,
    dy = box.top - box.bottom
  const scale = Math.min(
    Math.max(1, width - 2 * padding) / (dx || 1),
    Math.max(1, height - 2 * padding) / (dy || 1),
  )
  return (p: Point): Point => ({
    x: width / 2 + (p.x - box.left - dx / 2) * scale,
    y: height / 2 - (p.y - box.bottom - dy / 2) * scale,
  })
}

// Position.z uses decimetres. Allow GPS jitter, but reject implausible speeds
// and chords across long unsampled stretches even at accelerated replay.
export function plausibleMotion(a: Sample, b: Sample) {
  const dt = b.time - a.time
  return (
    dt > 0 && dt <= 5000 && Math.hypot(b.x - a.x, b.y - a.y) <= 40 + dt * 1.25
  )
}

export function adjacent(a: Sample, b: Sample) {
  return plausibleMotion(a, b) && Math.hypot(b.x - a.x, b.y - a.y) <= 900
}

export function interpolate(
  a: Sample | undefined,
  b: Sample,
  fraction: number,
): Point {
  if (!a || !adjacent(a, b)) return b
  const t = Math.max(0, Math.min(1, fraction))
  return { x: a.x + (b.x - a.x) * t, y: a.y + (b.y - a.y) * t }
}

export function animationFraction(
  now: number,
  receivedAt: number,
  previousReceivedAt: number,
) {
  const spacing = receivedAt - previousReceivedAt
  // Normal WS cadence is 200 ms. Snap after a missed tick or a suspended tab.
  return spacing <= 0 || spacing > 360
    ? 1
    : Math.min(1, Math.max(0, (now - receivedAt) / spacing))
}
