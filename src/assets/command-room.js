const board = document.querySelector('#command-room-board');
const connection = document.querySelector('#command-room-connection');
const room = document.querySelector('.command-room');
const workflows = document.querySelector('#room-workflows');
const workflowScroll = workflows?.querySelector('.command-room-workflow-scroll');
const boardToggle = document.querySelector('[data-room-board]');
const wideRoom = matchMedia('(min-width: 56rem)');
const reducedMotion = matchMedia('(prefers-reduced-motion: reduce)');
const activity = document.querySelector('#room-activity-feed');
const chat = document.querySelector('#room-chat-feed');
const controls = [...document.querySelectorAll('[data-room-view]')];
let view = 'chat';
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

function showDock(next, animate = false) {
  view = next;
  room.classList.toggle('command-room-dock-closed', !view);
  for (const control of controls) {
    const open = control.dataset.roomView === view;
    control.setAttribute('aria-pressed', String(open));
    const panel = document.getElementById(control.getAttribute('aria-controls'));
    panel.hidden = !open;
    if (open) {
      const feed = panel.querySelector('.command-room-feed');
      feed.scrollTop = feed.scrollHeight;
      if (animate) enter(panel, 'X', 8);
    }
  }
  updateBoardControl();
  if (animate && !view && !wideRoom.matches) enter(workflows.hidden ? board : workflows);
}
function updateBoardControl() {
  boardToggle.setAttribute('aria-pressed', String(!workflows.hidden && (!view || wideRoom.matches)));
}
if (room) {
  boardToggle.hidden = false;
  boardToggle.addEventListener('click', () => {
    const open = workflows.hidden || (!wideRoom.matches && Boolean(view));
    workflows.hidden = !open;
    board.hidden = open;
    if (!wideRoom.matches && view) showDock(null);
    else updateBoardControl();
    enter(open ? workflows : board);
  });
  for (const control of controls) {
    control.hidden = false;
    control.addEventListener('click', () => {
      showDock(view === control.dataset.roomView ? null : control.dataset.roomView, true);
    });
  }
  wideRoom.addEventListener('change', updateBoardControl);
  room.dataset.roomReady = '';
  showDock(location.hash === '#room-chat' || wideRoom.matches ? view : null);
}

function updateFeed(feed, content, append = false) {
  const list = feed.querySelector('ul');
  const incoming = content.querySelector('ul');
  const last = BigInt(list?.lastElementChild?.dataset.eventId ?? 0);
  const top = feed.scrollTop;
  const followLatest = feed.scrollHeight - feed.clientHeight - top < 2;
  if (append && list && incoming) {
    const first = BigInt(incoming.firstElementChild.dataset.eventId);
    const anchor = [...list.children].find(item => BigInt(item.dataset.eventId) >= first);
    const offset = anchor?.offsetTop;
    while (list.firstElementChild && BigInt(list.firstElementChild.dataset.eventId) < first) {
      list.firstElementChild.remove();
    }
    for (const item of [...incoming.children]) {
      if (BigInt(item.dataset.eventId) <= last) continue;
      item.classList.add('command-room-arrival');
      list.append(item);
    }
    feed.scrollTop = followLatest ? feed.scrollHeight : top - (offset ?? 0) + (anchor?.offsetTop ?? 0);
  } else {
    for (const item of incoming?.children ?? []) {
      if (BigInt(item.dataset.eventId) > last) item.classList.add('command-room-arrival');
    }
    feed.replaceChildren(content);
    feed.scrollTop = followLatest ? feed.scrollHeight : top;
  }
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
    updateFeed(chat, fragment(data), true);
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
  const region = [board, activity, workflowScroll].find(panel => panel?.contains(active));
  const focused = region && active.href;
  const label = focused && active.textContent;
  const pick = active.dataset.pick;
  const step = active.dataset.step;
  const ticket = selected;
  const focusScroll = board.querySelector('.command-room-focus')?.scrollTop;
  const update = fragment(data);
  const activityUpdate = update.querySelector('#room-activity-update');
  if (activity && activityUpdate) {
    if (activityUpdate.innerHTML !== activity.dataset.snapshot) {
      activity.dataset.snapshot = activityUpdate.innerHTML;
      updateFeed(activity, activityUpdate.content);
    }
    activityUpdate.remove();
  }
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
