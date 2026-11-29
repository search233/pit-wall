import circuits from './outlines.json'

type Circuit = (typeof circuits)[keyof typeof circuits]

function normalize(name: string) {
  return name.normalize('NFD').replace(/\p{M}/gu, '').toLowerCase().replace(/[^a-z0-9]/g, '')
}

// Accept exact venue names. A country or Grand Prix name can refer to different layouts.
const byName = new Map<string, Circuit>()
for (const [city, circuit] of Object.entries(circuits)) {
  byName.set(normalize(city), circuit)
  byName.set(normalize(circuit.name), circuit)
}

const aliases = {
  Losail: 'Lusail',
  'Lusail International Circuit': 'Lusail',
  'Monte Carlo': 'Monaco',
  'Mexico City Circuit': 'Mexico City',
  'Hermanos Rodriguez': 'Mexico City',
  'Abu Dhabi': 'Yas Marina',
  Interlagos: 'São Paulo',
  'Albert Park': 'Melbourne',
  'Marina Bay': 'Singapore',
  Catalunya: 'Barcelona',
  'Barcelona-Catalunya': 'Barcelona',
  'Las Vegas Strip': 'Las Vegas',
  'Miami Gardens': 'Miami',
  Madring: 'Madrid',
} satisfies Record<string, keyof typeof circuits>
for (const [alias, city] of Object.entries(aliases)) {
  byName.set(normalize(alias), circuits[city])
}

export function circuitOutline(name: string | null | undefined, year: number | null | undefined) {
  if (!name || !year) return null
  const circuit = byName.get(normalize(name))
  return circuit?.years.includes(year) ? circuit : null
}

// A previous edition can provide a labelled reference outline before a weekend's map is published.
export function referenceOutline(name: string | null, year: number | null) {
  const found = name && year ? byName.get(normalize(name)) : null
  if (!found || !year) return null
  const usable = found.years.filter((edition) => edition <= year)
  return usable.length ? { outline: found, year: Math.max(...usable) } : null
}
