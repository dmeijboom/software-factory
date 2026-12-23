const board = document.querySelector('#command-room-board');
const connection = document.querySelector('#command-room-connection');
const room = document.querySelector('.command-room');
const workflows = document.querySelector('#room-workflows');
const workflowScroll = workflows?.querySelector('.command-room-workflow-scroll');
const list = document.querySelector('#room-list');
const listContent = list?.querySelector('.command-room-workflow-scroll');
const views = { stage: board, board: workflows, list };
let listQuery = new URLSearchParams(location.search);
let listRequest;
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
  if (animate && !open && !wideRoom.matches) enter(Object.values(views).find(panel => !panel.hidden));
}
function showView(option) {
  const panel = views[option.value];
  const reveal = !wideRoom.matches && chatOpen;
  if (!panel.hidden && !reveal) return;
  for (const view of Object.values(views)) view.hidden = view !== panel;
  if (reveal) showDock(false);
  enter(panel);
  if (panel === list) refreshList();
}

async function refreshList(query = listQuery, manual = false) {
  listRequest?.abort();
  const request = new AbortController();
  listRequest = request;
  try {
    const response = await fetch(`/command-room/list?${query}`, { signal: request.signal, redirect: 'error' });
    const content = response.ok && fragment(await response.text()).querySelector('[data-room-list-content]');
    if (!content) throw new Error('List unavailable');
    if (request.signal.aborted || (!manual && listContent.contains(document.activeElement))) return;
    listQuery = query;
    const expanded = [...listContent.querySelectorAll('details')].map(group => group.open);
    if (!manual) content.querySelectorAll('details').forEach((group, i) => { group.open = expanded[i] ?? group.open; });
    const scroll = listContent.scrollTop;
    listContent.replaceChildren(content);
    listContent.scrollTop = manual ? 0 : scroll;
    if (manual) listContent.querySelector('#q')?.focus({ preventScroll: true });
  } catch (error) {
    if (error.name !== 'AbortError' && manual) roomStatus('Could not update the list. Try again.');
  }
}

let statusTimeout;
function roomStatus(message) {
  const status = document.querySelector('#room-decision-status');
  status.textContent = message;
  clearTimeout(statusTimeout);
  statusTimeout = setTimeout(() => { status.textContent = ''; }, 6000);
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

if (room) {
  const dialog = room.querySelector('.command-room-preview');
  const title = dialog.querySelector('h2');
  const content = dialog.querySelector('.command-room-preview-content');
  let previewRequest;
  dialog.addEventListener('close', () => previewRequest?.abort());
  room.addEventListener('click', async event => {
    if (event.defaultPrevented || event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
    const link = event.target.closest('a');
    if (!link || link.target || link.hasAttribute('download')) return;
    if (link.hasAttribute('data-room-clear')) {
      event.preventDefault();
      refreshList(new URLSearchParams(), true);
      return;
    }
    if (link.closest('dialog') || link.classList.contains('command-room-full-review') || link.origin !== location.origin ||
      link.search || link.hash || !/^\/(reviews|revisions)\/\d+$/.test(link.pathname)) return;
    event.preventDefault();
    const request = new AbortController();
    previewRequest = request;
    title.textContent = 'Review preview';
    dialog.querySelector('.command-room-full-review').href = link.href;
    content.textContent = 'Loading review…';
    dialog.showModal();
    try {
      const response = await fetch(`/command-room/review${link.pathname}`, { signal: request.signal, redirect: 'error' });
      const body = response.ok && fragment(await response.text()).querySelector('[data-room-preview]');
      if (!body) throw new Error('Preview unavailable');
      if (request.signal.aborted) return;
      title.textContent = body.dataset.roomPreview;
      content.replaceChildren(body);
      content.scrollTop = 0;
    } catch (error) {
      if (error.name !== 'AbortError') content.textContent = 'Could not load the preview. You can still open the full review.';
    }
  });
  room.addEventListener('submit', async event => {
    const form = event.target;
    if (form.matches('.directory-filters')) {
      event.preventDefault();
      refreshList(new URLSearchParams(new FormData(form)), true);
      return;
    }
    if (!form.matches('[data-room-decision]')) return;
    event.preventDefault();
    if (form.dataset.pending) return;
    const fields = new FormData(form, event.submitter);
    if (!fields.has('decision')) return;
    const feedback = form.elements.feedback;
    const status = form.querySelector('[data-room-decision-error]');
    const enabled = [...form.querySelectorAll('button:enabled')];
    form.dataset.pending = 'true';
    for (const button of enabled) button.disabled = true;
    feedback.readOnly = true;
    status.hidden = true;
    try {
      const response = await fetch(form.action, {
        method: 'POST', headers: { Accept: 'text/plain' },
        body: new URLSearchParams(fields), redirect: 'manual',
      });
      if (response.status !== 204) {
        const body = fragment(await response.text());
        throw new Error(body.querySelector('.notice p')?.textContent || 'Decision not recorded. Try again or open the full review.');
      }
      feedback.value = '';
      roomStatus(fields.get('decision') === 'approve' ? 'Approval recorded.' : 'Changes requested.');
    } catch (error) {
      status.hidden = false;
      status.textContent = error.message;
      if (!form.isConnected) roomStatus(error.message);
      delete form.dataset.pending;
      for (const button of enabled) button.disabled = false;
      feedback.readOnly = false;
    }
  });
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
  const pager = board.querySelector('.command-room-switcher .command-room-pager');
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
function showResultPage(results, page) {
  const pager = results.querySelector('.command-room-pager');
  if (!pager) return;
  const rows = [...results.querySelectorAll('.command-room-check-row')];
  const size = 4;
  const pages = Math.ceil(rows.length / size);
  page = Math.max(0, Math.min(page, pages - 1));
  results.dataset.resultPage = page;
  const start = page * size;
  const end = Math.min(start + size, rows.length);
  rows.forEach((row, i) => { row.hidden = i < start || i >= end; });
  pager.hidden = false;
  pager.querySelector('[data-result-step="-1"]').disabled = page === 0;
  pager.querySelector('[data-result-step="1"]').disabled = page + 1 === pages;
  pager.querySelector('[data-result-range]').textContent = `${start + 1}–${end} of ${rows.length}`;
}
function showResultPages(pages = new Map()) {
  for (const results of board.querySelectorAll('[data-review-results]')) {
    showResultPage(results, Number(pages.get(results.dataset.reviewResults) ?? 0));
  }
}
const stageResize = new ResizeObserver(entries => {
  const frame = entries[0]?.target.closest('.command-room-focus-frame');
  if (frame) updateStageScroll(frame);
});
function updateStageScroll(frame) {
  const stage = frame.querySelector('.command-room-focus');
  const more = frame.querySelector('[data-room-scroll-more]');
  // Use the full frame height so adding the cue does not itself trigger overflow.
  const canScroll = frame.clientHeight > 0 && stage.scrollHeight - stage.scrollTop - frame.clientHeight > 2;
  if (!canScroll && document.activeElement === more) stage.focus({ preventScroll: true });
  more.hidden = !canScroll;
}
function watchStageScroll() {
  stageResize.disconnect();
  const frame = board.querySelector('.command-room-focus-frame');
  if (!frame) return;
  const stage = frame.querySelector('.command-room-focus');
  const card = stage.querySelector('.command-room-spotlight:not([hidden])');
  stageResize.observe(stage);
  if (card) stageResize.observe(card);
  updateStageScroll(frame);
}
board.addEventListener('scroll', event => {
  if (event.target.matches('.command-room-focus')) updateStageScroll(event.target.parentElement);
}, true);
spotlight();
showQueuePage(0);
showResultPages();
watchStageScroll();
board.addEventListener('click', event => {
  if (event.target.closest('[data-room-scroll-more]')) {
    const stage = board.querySelector('.command-room-focus');
    stage.scrollBy({ top: Math.max(1, stage.clientHeight - 48) });
    return;
  }
  const resultStep = event.target.closest('[data-result-step]');
  if (resultStep) {
    const results = resultStep.closest('[data-review-results]');
    showResultPage(results, Number(results.dataset.resultPage) + Number(resultStep.dataset.resultStep));
    if (resultStep.disabled) results.querySelector('[data-result-step]:enabled')?.focus({ preventScroll: true });
    results.scrollIntoView({ block: 'nearest' });
    return;
  }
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
    watchStageScroll();
    enter(board.querySelector('[data-spotlight]:not([hidden])'));
  }
});
const events = new EventSource(board.dataset.events);
events.addEventListener('board', ({ data }) => {
  boardLive = true;
  showConnection();
  if (data === previous) return;
  if (previous && list && !list.hidden) refreshList();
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
  const formFocus = active.closest('[data-room-decision]') ? active : null;
  const drafts = new Map([...board.querySelectorAll('[data-room-decision]')].map(form => [form.getAttribute('action'), form]));
  for (const form of update.querySelectorAll('[data-room-decision]')) {
    const draft = drafts.get(form.getAttribute('action'));
    if (draft) form.replaceWith(draft);
  }
  const resultPages = new Map([...board.querySelectorAll('[data-review-results]')]
    .map(results => [results.dataset.reviewResults, results.dataset.resultPage]));
  const resultStep = active.dataset.resultStep;
  board.replaceChildren(update);
  showResultPages(resultPages);
  spotlight(ticket);
  if (resultStep && ticket === selected) {
    const results = board.querySelector('[data-spotlight]:not([hidden]) [data-review-results]');
    (results?.querySelector(`[data-result-step="${resultStep}"]:enabled`) ??
      results?.querySelector('[data-result-step]:enabled'))?.focus({ preventScroll: true });
  }
  if (ticket && selected !== ticket) enter(board.querySelector('.command-room-spotlight:not([hidden])'));
  if (focusScroll && selected === ticket) board.querySelector('.command-room-focus').scrollTop = focusScroll;
  watchStageScroll();
  if (ticket === selected && active.matches('[data-room-scroll-more], .command-room-focus')) {
    const stage = board.querySelector('.command-room-focus');
    const more = board.querySelector('[data-room-scroll-more]:not([hidden])');
    (active.matches('[data-room-scroll-more]') ? more ?? stage : stage)?.focus({ preventScroll: true });
  }
  showQueuePage(queuePage, pick);
  if (step) board.querySelector(`[data-step="${step}"]:enabled`)?.focus({ preventScroll: true });
  if (pick) [...board.querySelectorAll('[data-pick]')].find(button => button.dataset.pick === pick)?.focus({ preventScroll: true });
  if (formFocus?.isConnected) formFocus.focus({ preventScroll: true });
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
