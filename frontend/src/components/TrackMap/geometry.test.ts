import { describe, expect, it } from 'vitest'
import {
  animationFraction,
  boundingBox,
  interpolate,
  projection,
} from './geometry'

describe('track projection', () => {
  it('ignores invalid points and finds all signed extrema', () => {
    expect(boundingBox([])).toBeNull()
    expect(
      boundingBox([
        { x: NaN, y: 100 },
        { x: -90, y: 12 },
        { x: 10, y: -8 },
      ]),
    ).toEqual({ left: -90, right: 10, bottom: -8, top: 12 })
  })
  it('centers a wide circuit, flips Y and preserves scale with padding', () => {
    const project = projection(
      { left: -50, right: 50, bottom: 30, top: 80 },
      240,
      200,
      20,
    )
    expect(project({ x: -50, y: 30 })).toEqual({ x: 20, y: 150 })
    expect(project({ x: 50, y: 80 })).toEqual({ x: 220, y: 50 })
  })
  it('keeps isolated points and vertical tracks centered', () => {
    expect(
      projection(
        { left: 7, right: 7, bottom: 3, top: 3 },
        100,
        80,
      )({ x: 7, y: 3 }),
    ).toEqual({ x: 50, y: 40 })
    expect(
      projection(
        { left: 7, right: 7, bottom: 0, top: 10 },
        100,
        80,
        10,
      )({ x: 7, y: 10 }),
    ).toEqual({ x: 50, y: 10 })
  })
})
describe('animation on the receipt clock', () => {
  const a = { x: -10, y: 0, time: 1000 },
    b = { x: 50, y: 120, time: 1200 }
  it('advances every refresh between server ticks and clamps at both ends', () => {
    for (let tick = 0; tick <= 12; tick++) {
      const t = animationFraction(400 + (tick * 1000) / 60, 400, 200)
      const p = interpolate(a, b, t)
      expect(p.x).toBeCloseTo(-10 + tick * 5)
      expect(p.y).toBeCloseTo(tick * 10)
    }
    expect(interpolate(a, b, -1)).toEqual({ x: -10, y: 0 })
    expect(interpolate(a, b, 9)).toEqual({ x: 50, y: 120 })
  })
  it('snaps on rewind, seek, missing ticks and implausible jumps', () => {
    for (const target of [
      { ...b, time: 500 },
      { ...b, time: 20_000 },
      { ...b, x: 9000 },
    ]) {
      expect(interpolate(a, target, 0.2)).toBe(target)
    }
    expect(animationFraction(710, 700, 300)).toBe(1)
    expect(animationFraction(310, 300, 300)).toBe(1)
    expect(interpolate(undefined, b, 0.1)).toBe(b)
  })
})
