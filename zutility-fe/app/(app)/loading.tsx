export default function AppLoading() {
  return (
    <div className="space-y-5" aria-busy="true">
      <div className="h-4 w-24 animate-pulse rounded-sm bg-paper-3" />
      <div className="h-8 w-64 max-w-full animate-pulse rounded-sm bg-paper-3" />
      <div className="grid gap-3 sm:grid-cols-2">
        <div className="h-28 animate-pulse rounded-lg border border-line bg-cream" />
        <div className="h-28 animate-pulse rounded-lg border border-line bg-cream" />
      </div>
      <div className="h-40 animate-pulse rounded-lg border border-line bg-cream" />
    </div>
  )
}
