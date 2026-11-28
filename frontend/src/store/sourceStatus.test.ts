import { describe, expect, it } from 'vitest'
import type { PlaybackStatus } from '../types/generated/PlaybackStatus'
import { liveSourceRunning, sourceIndicator } from './sourceStatus'

const live: PlaybackStatus = {
  mode: 'live',
  phase: 'playing',
  connection_status: 'connected',
  subscribed_channels: [],
  recording: false,
  file: null,
  position_ms: 0,
  duration_ms: null,
  speed: 1,
  buffered_frames: 0,
  last_error: null,
}

describe('live source controls', () => {
  it('allows stopping an active reconnect and restarting after a stop or failure', () => {
    expect(liveSourceRunning({ ...live, connection_status: 'reconnecting' })).toBe(true)
    expect(liveSourceRunning({ ...live, phase: 'ended' })).toBe(false)
    expect(liveSourceRunning({ ...live, phase: 'failed' })).toBe(false)
    expect(liveSourceRunning({ ...live, mode: 'replay' })).toBe(false)
  })

  it('distinguishes the local socket from the upstream even with a cached race frame', () => {
    expect(sourceIndicator('connected', live).label).toBe('实时源已连接')
    expect(sourceIndicator('connected', { ...live, connection_status: 'reconnecting' }).label)
      .toBe('实时源重连中')
    expect(sourceIndicator('connected', { ...live, phase: 'failed' }).label).toBe('实时源失败')
    expect(sourceIndicator('connected', { ...live, phase: 'ended' }).state).toBe('offline')
    expect(sourceIndicator('reconnecting', live).label).toBe('本机服务重连中')
    expect(sourceIndicator('connected', null).state).toBe('connecting')
  })
})
