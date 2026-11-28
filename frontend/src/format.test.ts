import { describe, expect, it } from 'vitest'
import { clock, formatGap, formatLap, missing } from './format'

describe('timing display', () => {
  it.each([
    ['1:23.4', '1:23.400'],
    ['58.006', '0:58.006'],
    ['0:00', '0:00.000'],
    ['1:70.1', missing],
    ['OUT', missing],
    [null, missing],
  ])('formats lap %s', (input, expected) => {
    expect(formatLap(input)).toBe(expected)
  })
  it('keeps seconds, laps and unavailable gaps distinct', () => {
    expect(formatGap({ kind: 'seconds', value: 0 })).toBe('+0.000')
    expect(formatGap({ kind: 'seconds', value: 1.2599 })).toBe('+1.260')
    expect(formatGap({ kind: 'laps', value: 2 })).toBe('+2L')
    expect(formatGap(null)).toBe(missing)
  })
  it('formats session offsets across hour boundaries', () =>
    expect(clock(3601007)).toBe('01:00:01'))
})
