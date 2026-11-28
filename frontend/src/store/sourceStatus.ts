import type { PlaybackStatus } from '../types/generated/PlaybackStatus'
import type { Connection } from './useRaceStore'

export function liveSourceRunning(status: PlaybackStatus | null) {
  return status?.mode === 'live' && status.phase === 'playing'
}

export function sourceIndicator(connection: Connection, status: PlaybackStatus | null) {
  if (connection !== 'connected') {
    const labels = {
      connecting: '正在连接本机服务',
      reconnecting: '本机服务重连中',
      offline: '本机服务已断开',
    }
    return { state: connection, label: labels[connection] }
  }
  if (!status) return { state: 'connecting', label: '等待读取数据源状态' }
  if (status.mode !== 'live') return { state: 'connected', label: '本机服务已连接' }
  if (status.phase === 'failed') return { state: 'offline', label: '实时源失败' }
  if (status.phase === 'ended') return { state: 'offline', label: '实时源已断开' }
  switch (status.connection_status) {
    case 'connected':
      return { state: 'connected', label: '实时源已连接' }
    case 'reconnecting':
      return { state: 'reconnecting', label: '实时源重连中' }
    case 'disconnected':
      return { state: 'offline', label: '实时源已断开' }
  }
}
