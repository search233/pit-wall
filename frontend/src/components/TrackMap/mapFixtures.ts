import type { MapPackage } from '../../types/generated/MapPackage'

// Synthetic laps exercise projection and rendering. All distances below are arbitrary.
export function exampleMapPackage(venue: string, circuitKey: number): MapPackage {
  return {
    schema_version: 1,
    year: 2026,
    circuit_key: circuitKey,
    venue,
    revision: 'synthetic-unit-test',
    effective_from: '2026-01-01T00:00:00Z',
    reference_only: false,
    outline_revision: 'fda4a2f74728fa033c81ba8d3b628966a4a095d2',
    control: 0.125,
    sector_ends: [0.25, 0.625],
    corners: [0.1, 0.4, 0.8].map((fraction, i) => ({ number: i + 1, fraction })),
    flag_zones: [
      { number: 5, start: 0.125, end: 0.5 },
      { number: 6, start: 0.5, end: 0.875 },
      { number: 7, start: 0.875, end: 0.125 },
    ],
    sources: [{ layer: 'geometry', source: 'Synthetic test fixture', license: 'MIT' }],
  }
}
