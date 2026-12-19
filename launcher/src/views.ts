type Page = {
  render(): string
  restoreFocus?: boolean
  mounted?(): void
  update?(): void
}

// Bound by the shell before bootstrap. Async operations can request a redraw
// without importing the shell or depending on another page's implementation.
type Views = {
  renderPane(): void
  refreshProfileControls(): void
  updateChrome(): void
  updateTopbarLiveChip(): void
  updateQuickGraphics(): void
  updateFactsBar(): void
  drawSettingsTabContent(): void
  syncSettingsCounts(): void
  refreshSettingsViewPreservingFocus(): void
}

let views: Views

function connectViews(callbacks: Views): void {
  views = callbacks
}

export { connectViews, type Page, views }
