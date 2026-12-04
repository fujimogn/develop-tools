import type { Route } from './+types/child-detail'

export function loader({ params }: Route.LoaderArgs): string {
  return params.childId
}
