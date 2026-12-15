import { apiGet } from "@/lib/api"
import type { CatalogueResponse } from "@/lib/types"

const TTL_MS = 5 * 60_000

let cachedCatalogue: CatalogueResponse | null = null
let cachedAt = 0
let inFlight: Promise<CatalogueResponse> | null = null

export function loadCatalogue(): Promise<CatalogueResponse> {
  if (cachedCatalogue && Date.now() - cachedAt < TTL_MS) {
    return Promise.resolve(cachedCatalogue)
  }
  if (!inFlight) {
    inFlight = apiGet<CatalogueResponse>("/api/v1/catalogue")
      .then((data) => {
        cachedCatalogue = data
        cachedAt = Date.now()
        return data
      })
      .finally(() => {
        inFlight = null
      })
  }
  return inFlight
}
