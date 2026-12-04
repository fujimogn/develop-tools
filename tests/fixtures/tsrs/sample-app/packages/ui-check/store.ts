export type Item = {
  id: string
  title: string
  links?: { href: string; label: string }[]
  where?: string
  operation?: string
  judge?: string
  premise?: string
}

export const item: Item = { id: "item-1", title: "fixture" }
