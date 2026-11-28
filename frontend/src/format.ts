import type { Gap } from './types/generated/Gap'

export const missing = '—'
export function formatGap(gap: Gap | null) {
  if (!gap || !Number.isFinite(gap.value)) return missing
  return gap.kind === 'laps'
    ? '+' + gap.value + 'L'
    : '+' + gap.value.toFixed(3)
}
export function formatLap(raw: string | null) {
  if (!raw) return missing
  const match = /^(?:(\d+):)?(\d{1,2})(?:\.(\d{1,3}))?$/.exec(raw.trim())
  if (!match || (match[1] && +match[2] >= 60)) return missing
  const seconds = +(match[1] ?? 0) * 60 + +match[2]
  return (
    Math.floor(seconds / 60) +
    ':' +
    String(seconds % 60).padStart(2, '0') +
    '.' +
    (match[3] ?? '').padEnd(3, '0')
  )
}
export function clock(ms: number) {
  const s = Math.floor(Math.max(0, ms) / 1000)
  return [Math.floor(s / 3600), Math.floor(s / 60) % 60, s % 60]
    .map((n) => String(n).padStart(2, '0'))
    .join(':')
}
