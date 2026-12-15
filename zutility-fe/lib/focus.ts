export function focusField(id?: string) {
  if (typeof document === "undefined" || !id) return
  requestAnimationFrame(() => document.getElementById(id)?.focus())
}
