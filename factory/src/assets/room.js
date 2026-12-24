const list = document.querySelector('#room-runs');
const live = document.querySelector('#room-live');
const stream = new EventSource('/room/events');
const reducedMotion = matchMedia('(prefers-reduced-motion: reduce)');
let timer;
let loading = false;
let pending = false;
let signedOut = false;
let previousMarkup;

function setLive(state, message) {
  live.dataset.state = state;
  if (live.textContent !== message) live.textContent = message;
}

function schedule() {
  if (timer || signedOut) return;
  timer = setTimeout(refresh, 400);
}

function enter(element) {
  element?.animate([
    { opacity: 0.65, transform: 'translateY(6px)' },
    { opacity: 1, transform: 'none' },
  ], { duration: 180, easing: 'ease-out' });
}

function runRows(area) {
  return list.querySelectorAll(`${area} .room-run-link`);
}

function replaceWorkspace(markup) {
  const focused = Array.from(list.querySelectorAll('a'));
  const focusedIndex = focused.indexOf(document.activeElement);
  const focusedLink = focused[focusedIndex]?.getAttribute('href');
  const view = () => list.querySelector('.room-switch a[aria-current]')?.getAttribute('href');
  const spotlight = () => list.querySelector('.room-spotlight')?.dataset.runId;
  const previousView = view();
  const previousSpotlight = spotlight();
  const animate = !reducedMotion.matches;
  const areas = ['.room-main', '.room-activity'];
  const rowStatus = row => row.querySelector('[data-status]')?.dataset.status;
  const previousRows = animate && areas.map(area => new Map(
    Array.from(runRows(area), row => [row.href, rowStatus(row)]),
  ));

  list.innerHTML = markup;
  if (focusedLink) {
    const links = Array.from(list.querySelectorAll('a'));
    const replacement = links[focusedIndex]?.getAttribute('href') === focusedLink
      ? links[focusedIndex]
      : links.find(link => link.getAttribute('href') === focusedLink);
    replacement?.focus({ preventScroll: true });
  }
  if (!animate) return;

  const switched = previousView !== view();
  if (switched) enter(list.querySelector('.room-main'));
  else if (previousSpotlight !== spotlight()) enter(list.querySelector('.room-spotlight'));
  areas.forEach((area, index) => {
    if (switched && index === 0) return;
    for (const row of runRows(area)) {
      if (previousRows[index].get(row.href) !== rowStatus(row)) enter(row);
    }
  });
}

async function refresh() {
  clearTimeout(timer);
  timer = undefined;
  if (signedOut) return;
  if (loading) {
    pending = true;
    return;
  }
  loading = true;
  pending = false;
  const search = window.location.search;
  try {
    const response = await fetch('/room/runs' + search);
    if (response.status === 401) {
      signedOut = true;
      clearInterval(poll);
      stream.close();
      setLive('waiting', 'Session expired. Reload to sign in.');
    } else if (response.ok) {
      const markup = await response.text();
      if (search !== window.location.search) return;
      if (previousMarkup !== markup) {
        previousMarkup = markup;
        replaceWorkspace(markup);
      }
      if (stream.readyState === EventSource.OPEN) setLive('live', 'Live');
      else setLive('waiting', 'Reconnecting…');
    } else {
      setLive('waiting', 'Fabro unavailable. Retrying…');
    }
  } catch {
    setLive('waiting', 'Connection lost. Retrying…');
  } finally {
    loading = false;
    if (!signedOut && search !== window.location.search) refresh();
    else if (pending) schedule();
  }
}

list.addEventListener('click', event => {
  const link = event.target.closest('.room-switch a, .room-tiles a');
  if (!link || signedOut || event.defaultPrevented || event.button !== 0 ||
      event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
  event.preventDefault();
  if (link.href !== window.location.href) history.pushState(null, '', link.href);
  refresh();
});
window.addEventListener('popstate', refresh);

stream.addEventListener('open', schedule);
stream.addEventListener('refresh', schedule);
stream.addEventListener('error', () => {
  if (!signedOut) setLive('waiting', 'Reconnecting…');
  schedule();
});
const poll = setInterval(schedule, 20000);
