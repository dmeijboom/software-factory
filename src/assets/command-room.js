const board = document.querySelector('#command-room-board');
const connection = document.querySelector('#command-room-connection');
const room = document.querySelector('.command-room');
const workflows = document.querySelector('#room-workflows');
const workflowScroll = workflows?.querySelector('.command-room-workflow-scroll');
const viewSwitch = document.querySelector('.command-room-view-switch');
const wideRoom = matchMedia('(min-width: 56rem)');
const reducedMotion = matchMedia('(prefers-reduced-motion: reduce)');
const chatToggle = document.querySelector('[data-room-chat]');
const chatPanel = document.querySelector('#room-chat');
const chat = document.querySelector('#room-chat-feed');
let chatOpen = false;
let boardLive = false;
let chatLive = false;

function showConnection() {
  connection.dataset.live = String(boardLive && (!chat || chatLive));
  const status = !boardLive ? 'Workflow updates reconnecting…'
    : chat && !chatLive ? 'Chat reconnecting…' : 'Live';
  if (connection.textContent !== status) connection.textContent = status;
}

function enter(element, direction = 'Y', distance = 6) {
  if (!element || reducedMotion.matches || !element.getClientRects().length) return;
  for (const animation of element.getAnimations()) animation.cancel();
  element.animate([
    { opacity: 0.65, transform: `translate${direction}(${distance}px)` },
    { opacity: 1, transform: 'none' },
  ], { duration: 180, easing: 'ease-out' });
}

function showDock(open, animate = false) {
  chatOpen = open;
  room.classList.toggle('command-room-dock-closed', !open);
  chatToggle.setAttribute('aria-pressed', String(open));
  chatPanel.hidden = !open;
  if (open) {
    chat.scrollTop = chat.scrollHeight;
    if (animate) enter(chatPanel, 'X', 8);
  }
  if (animate && !open && !wideRoom.matches) enter(workflows.hidden ? board : workflows);
}
function showView(option) {
  const open = option.value === 'board';
  const reveal = !wideRoom.matches && chatOpen;
  if (open === board.hidden && !reveal) return;
  workflows.hidden = !open;
  board.hidden = open;
  if (reveal) showDock(false);
  enter(open ? workflows : board);
}
if (room) {
  viewSwitch.hidden = false;
  viewSwitch.addEventListener('change', event => showView(event.target));
  // Clicking the already-selected view also returns from the mobile chat overlay.
  viewSwitch.addEventListener('click', event => {
    if (event.target.matches('input:checked') && chatOpen && !wideRoom.matches) showView(event.target);
  });
  chatToggle.hidden = false;
  chatToggle.addEventListener('click', () => showDock(!chatOpen, true));
  room.dataset.roomReady = '';
  showDock(location.hash === '#room-chat' || wideRoom.matches);
}

function updateFeed(content) {
  const list = chat.querySelector('ul');
  const incoming = [...content.querySelector('ul').children];
  const keys = new Set(incoming.map(item => item.dataset.entry));
  const existing = new Map([...list.children].map(item => [item.dataset.entry, item]));
  const followLatest = chat.scrollHeight - chat.clientHeight - chat.scrollTop < 2;
  const anchor = [...list.children].find(item => keys.has(item.dataset.entry) &&
    item.getBoundingClientRect().bottom > chat.getBoundingClientRect().top);
  const offset = anchor?.getBoundingClientRect().top;
  for (const [key, item] of existing) {
    if (!keys.has(key)) item.remove();
  }
  // Reuse entries so the log announces only arrivals and focused links stay in place.
  let cursor = list.firstElementChild;
  for (const item of incoming) {
    const current = existing.get(item.dataset.entry);
    if (!current) item.classList.add('command-room-arrival');
    else if (item.dataset.entry.startsWith('activity-')) {
      const time = item.querySelector('time');
      const shownTime = current.querySelector('time');
      if (time && shownTime?.dateTime === time.dateTime) time.textContent = shownTime.textContent;
      if (item.innerHTML !== current.innerHTML) current.replaceChildren(...item.childNodes);
    }
    if (current && current === cursor) cursor = cursor.nextElementSibling;
    else list.insertBefore(current ?? item, cursor);
  }
  chat.querySelector('.command-room-panel-empty')?.remove();
  const empty = content.querySelector('.command-room-panel-empty');
  if (empty) chat.prepend(empty);
  if (followLatest) chat.scrollTop = chat.scrollHeight;
  else if (anchor) chat.scrollTop += anchor.getBoundingClientRect().top - offset;
}

function fragment(markup) {
  const template = document.createElement('template');
  template.innerHTML = markup;
  return template.content;
}

if (chat) {
  const messages = new EventSource(chat.dataset.events);
  messages.addEventListener('chat', ({ data }) => {
    chatLive = true;
    showConnection();
    updateFeed(fragment(data));
  });
  messages.onerror = () => { chatLive = false; showConnection(); };
  const form = document.querySelector('form.command-room-compose');
  form?.addEventListener('submit', async event => {
    event.preventDefault();
    const button = form.querySelector('button');
    const input = form.elements.body;
    const status = document.querySelector('#room-send-status');
    const draft = input.value;
    button.disabled = true;
    status.hidden = true;
    try {
      const response = await fetch(form.action, {
        method: 'POST',
        headers: { Accept: 'text/plain' },
        body: new URLSearchParams(new FormData(form)),
        redirect: 'manual',
      });
      if (response.status !== 204) throw new Error('Send failed');
      if (input.value === draft) input.value = '';
      chat.scrollTop = chat.scrollHeight;
    } catch {
      status.hidden = false;
      status.textContent = 'Message not confirmed. Check the chat before retrying.';
    } finally {
      button.disabled = false;
    }
  });
}

const relativeTime = new Intl.RelativeTimeFormat('en', { numeric: 'auto' });
const units = [['year', 31536000], ['month', 2592000], ['day', 86400], ['hour', 3600], ['minute', 60], ['second', 1]];
let previous;

function refreshAges() {
  const now = Math.floor(Date.now() / 1000);
  for (const time of (room ?? board).querySelectorAll('time[datetime]')) {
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
board.addEventListener('click', event => {
  const step = event.target.closest('[data-step]');
  if (step) {
    showQueuePage(queuePage + Number(step.dataset.step));
    board.querySelector('[data-pick]:not([hidden])')?.focus({ preventScroll: true });
    enter(board.querySelector('.command-room-gallery'), 'X', 6 * Number(step.dataset.step));
    return;
  }
  const button = event.target.closest('[data-pick]');
  if (button && selected !== button.dataset.pick) {
    spotlight(button.dataset.pick);
    board.querySelector('.command-room-focus').scrollTop = 0;
    enter(board.querySelector('[data-spotlight]:not([hidden])'));
  }
});
const events = new EventSource(board.dataset.events);
events.addEventListener('board', ({ data }) => {
  boardLive = true;
  showConnection();
  if (data === previous) return;
  previous = data;
  const active = document.activeElement;
  const region = [board, workflowScroll].find(panel => panel?.contains(active));
  const focused = region && active.href;
  const label = focused && active.textContent;
  const pick = active.dataset.pick;
  const step = active.dataset.step;
  const ticket = selected;
  const focusScroll = board.querySelector('.command-room-focus')?.scrollTop;
  const update = fragment(data);
  const workflowUpdate = update.querySelector('#room-workflows-update');
  if (workflowScroll && workflowUpdate) {
    if (workflowUpdate.innerHTML !== workflowScroll.dataset.snapshot) {
      const previousStates = new Map([...workflowScroll.querySelectorAll('[data-workflow-ticket]')]
        .map(row => [row.dataset.workflowTicket, row.dataset.workflowStatus]));
      const top = workflowScroll.scrollTop;
      workflowScroll.dataset.snapshot = workflowUpdate.innerHTML;
      workflowScroll.replaceChildren(workflowUpdate.content);
      workflowScroll.scrollTop = top;
      for (const row of workflowScroll.querySelectorAll('[data-workflow-ticket]')) {
        if (previousStates.get(row.dataset.workflowTicket) !== row.dataset.workflowStatus) enter(row);
      }
    }
    workflowUpdate.remove();
  }
  board.replaceChildren(update);
  spotlight(ticket);
  if (ticket && selected !== ticket) enter(board.querySelector('.command-room-spotlight:not([hidden])'));
  if (focusScroll && selected === ticket) board.querySelector('.command-room-focus').scrollTop = focusScroll;
  showQueuePage(queuePage, pick);
  if (step) board.querySelector(`[data-step="${step}"]:enabled`)?.focus({ preventScroll: true });
  if (pick) [...board.querySelectorAll('[data-pick]')].find(button => button.dataset.pick === pick)?.focus({ preventScroll: true });
  if (focused) {
    const links = Array.from(region.querySelectorAll('a'));
    const link = links.find(link => link.href === focused && link.textContent === label);
    link?.focus({ preventScroll: true });
  }
});
events.onerror = () => {
  boardLive = false;
  showConnection();
};
