const board = document.querySelector('#command-room-board');
const connection = document.querySelector('#command-room-connection');
const events = new EventSource(board.dataset.events);
const relativeTime = new Intl.RelativeTimeFormat('en', { numeric: 'auto' });
const units = [['year', 31536000], ['month', 2592000], ['day', 86400], ['hour', 3600], ['minute', 60], ['second', 1]];
let previous;

function refreshAges() {
  const now = Math.floor(Date.now() / 1000);
  for (const time of board.querySelectorAll('time[datetime]')) {
    const seconds = Math.floor(Date.parse(time.dateTime) / 1000) - now;
    if (!Number.isFinite(seconds)) continue;
    const [unit, size] = units.find(([, size]) => Math.abs(seconds) >= size) ?? units.at(-1);
    time.textContent = relativeTime.format(Math.trunc(seconds / size), unit);
  }
}

setInterval(refreshAges, 15_000);
events.addEventListener('board', ({ data }) => {
  connection.textContent = 'Live · updates automatically';
  if (data === previous) return;
  previous = data;
  const active = document.activeElement;
  const focused = board.contains(active) && active.href;
  const panel = focused && active.closest('[data-room-panel]')?.dataset.roomPanel;
  const label = focused && active.textContent;
  const more = board.querySelector('#command-room-more');
  const summaryFocused = active === more?.querySelector('summary');
  const expanded = more?.open;
  board.innerHTML = data;
  const updatedMore = board.querySelector('#command-room-more');
  if (updatedMore) {
    updatedMore.open = Boolean(expanded);
    if (summaryFocused) updatedMore.querySelector('summary').focus({ preventScroll: true });
  }
  if (panel) {
    const region = board.querySelector(`[data-room-panel="${panel}"]`);
    const links = Array.from(region?.querySelectorAll('a') ?? []);
    const link = links.find(link => link.href === focused && link.textContent === label);
    link?.focus({ preventScroll: true });
  }
});
events.onerror = () => {
  connection.textContent = 'Updates interrupted · showing the last snapshot';
};
