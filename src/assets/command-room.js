const board = document.querySelector('#command-room-board');
const connection = document.querySelector('#command-room-connection');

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
let selected;
let queuePage = 0;
function showQueuePage(page, focusedTicket) {
  const buttons = [...board.querySelectorAll('[data-pick]')];
  const pager = board.querySelector('.command-room-pager');
  if (!pager) { queuePage = 0; return; }
  const pageSize = 8;
  const pages = Math.ceil(buttons.length / pageSize);
  const index = buttons.findIndex(button => button.dataset.pick === focusedTicket);
  queuePage = index < 0 ? Math.max(0, Math.min(page, pages - 1)) : Math.floor(index / pageSize);
  buttons.forEach((button, i) => { button.hidden = Math.floor(i / pageSize) !== queuePage; });
  pager.hidden = pages <= 1;
  pager.querySelector('[data-step="-1"]').disabled = queuePage === 0;
  pager.querySelector('[data-step="1"]').disabled = queuePage === pages - 1;
  pager.querySelector('[data-page-label]').textContent = `${queuePage + 1} / ${pages}`;
}
function spotlight(ticket) {
  const items = [...board.querySelectorAll('[data-spotlight]')];
  selected = (items.find(item => item.dataset.spotlight === ticket) ?? items[0])?.dataset.spotlight;
  for (const item of items) item.hidden = item.dataset.spotlight !== selected;
  for (const button of board.querySelectorAll('[data-pick]')) {
    button.setAttribute('aria-pressed', String(button.dataset.pick === selected));
  }
  const switcher = board.querySelector('.command-room-switcher');
  if (switcher) switcher.hidden = false;
}
spotlight();
showQueuePage(0);
const initialFeed = board.querySelector('.command-room-feed');
if (initialFeed) initialFeed.scrollTop = initialFeed.scrollHeight;
board.addEventListener('click', event => {
  const step = event.target.closest('[data-step]');
  if (step) {
    showQueuePage(queuePage + Number(step.dataset.step));
    board.querySelector('[data-pick]:not([hidden])')?.focus({ preventScroll: true });
    return;
  }
  const button = event.target.closest('[data-pick]');
  if (button && selected !== button.dataset.pick) {
    spotlight(button.dataset.pick);
    board.querySelector('.command-room-focus').scrollTop = 0;
  }
});
const events = new EventSource(board.dataset.events);
events.addEventListener('board', ({ data }) => {
  connection.textContent = 'Live · updates automatically';
  if (data === previous) return;
  previous = data;
  const active = document.activeElement;
  const focused = board.contains(active) && active.href;
  const panel = focused && active.closest('[data-room-panel]')?.dataset.roomPanel;
  const label = focused && active.textContent;
  const pick = active.dataset.pick;
  const step = active.dataset.step;
  const ticket = selected;
  const focusScroll = board.querySelector('.command-room-focus')?.scrollTop;
  const feed = board.querySelector('.command-room-feed');
  const lastEventId = BigInt(feed?.lastElementChild?.dataset.eventId ?? 0);
  const followLatest = !feed || feed.scrollHeight - feed.clientHeight - feed.scrollTop < 2;
  board.innerHTML = data;
  const updatedFeed = board.querySelector('.command-room-feed');
  if (updatedFeed) {
    for (const message of updatedFeed.children) {
      if (BigInt(message.dataset.eventId) > lastEventId) message.classList.add('command-room-arrival');
    }
    updatedFeed.scrollTop = followLatest ? updatedFeed.scrollHeight : feed.scrollTop;
  }
  spotlight(ticket);
  if (focusScroll && selected === ticket) board.querySelector('.command-room-focus').scrollTop = focusScroll;
  showQueuePage(queuePage, pick);
  if (step) board.querySelector(`[data-step="${step}"]:enabled`)?.focus({ preventScroll: true });
  if (pick) [...board.querySelectorAll('[data-pick]')].find(button => button.dataset.pick === pick)?.focus({ preventScroll: true });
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
