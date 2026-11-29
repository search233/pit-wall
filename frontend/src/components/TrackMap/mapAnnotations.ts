import type { Point } from './geometry'
import type { CalibratedLapPath } from './lapPath'
import { plotWidth, type LabelBox } from './miniSectors'

type Transform = { x: number; y: number; scale: number }

type Landmark = {
  label: string
  title: string
  point: Point
  tick?: Point
}

// The label stays in screen units while its anchor follows the circuit.
// Try nearby positions first, keeping text off the racing line and other labels.
function placeLabel(mark: Landmark, viewHeight: number, road: Point[], reserved: LabelBox[]) {
  const w = mark.label.length * 6 + 4
  const h = 12
  let fallback: LabelBox | undefined
  for (const gap of [5, 10, 16, 22, 30, 40]) {
    for (const [dx, dy] of [[0, -1], [0, 1], [1, 0], [-1, 0], [1, -1], [-1, -1], [1, 1], [-1, 1]]) {
      const x = mark.point.x + dx * (gap + w / 2) - w / 2
      const y = mark.point.y + dy * (gap + h / 2) - h / 2
      if (x < 1 || x + w > plotWidth - 1 || y < 1 || y + h > viewHeight - 1) continue
      if (reserved.some((box) => x < box.x + box.w + 1 && x + w + 1 > box.x &&
          y < box.y + box.h + 1 && y + h + 1 > box.y)) continue
      const box = { x, y, w, h }
      fallback ??= box
      // A focused car has a 9.5-unit halo and can appear anywhere on the road.
      if (!road.some((p) => p.x > x - 10 && p.x < x + w + 10 && p.y > y - 10 && p.y < y + h + 10)) return box
    }
  }
  return fallback ?? { x: mark.point.x - w / 2, y: mark.point.y - h / 2, w, h }
}

export function mapAnnotations(lap: CalibratedLapPath, transform: Transform, viewHeight: number) {
  const project = (p: Point) => ({ x: transform.x + p.x * transform.scale, y: transform.y + p.y * transform.scale })
  const vertices = lap.vertices.map(project)
  const road: Point[] = []
  for (let i = 1; i < vertices.length; i++) {
    const a = vertices[i - 1], b = vertices[i]
    const steps = Math.ceil(Math.hypot(b.x - a.x, b.y - a.y) / 3)
    for (let n = 0; n < steps; n++) road.push({ x: a.x + (b.x - a.x) * n / steps, y: a.y + (b.y - a.y) * n / steps })
  }
  const marks: Landmark[] = []
  for (let sector = 0; sector < 3; sector++) {
    const start = lap.pointAtSector(sector, 0), next = lap.pointAtSector(sector, .005)
    if (!start || !next) continue
    const length = Math.hypot(next.x - start.x, next.y - start.y)
    if (!length) continue
    const label = sector === 0 ? 'S3/S1' : `S${sector}/S${sector + 1}`
    marks.push({ label, title: (sector === 0 ? '起终计圈线 · ' : '赛段分界 · ') + label,
      point: project(start), tick: { x: 6 * (next.y - start.y) / length, y: 6 * (start.x - next.x) / length } })
  }
  for (const corner of lap.corners) {
    const turn = String(corner.number) + (corner.letter ?? '')
    marks.push({ label: 'T' + turn, title: turn + ' 号弯', point: project(corner.point) })
  }
  const boxes: LabelBox[] = []
  const labels = marks.map((mark) => {
    const box = placeLabel(mark, viewHeight, road, boxes)
    boxes.push(box)
    return { ...mark, box }
  })
  return { labels, boxes }
}
