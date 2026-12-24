const list = document.querySelector('#room-runs');
const live = document.querySelector('#room-live');
const stream = new EventSource('/room/events');
let timer;
let loading = false;
let pending = false;
let signedOut = false;
let previousMarkup;

function schedule() {
  if (timer || signedOut) return;
  timer = setTimeout(refresh, 400);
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
      live.textContent = 'Session expired. Reload to sign in.';
    } else if (response.ok) {
      const markup = await response.text();
      if (search !== window.location.search) return;
      if (previousMarkup !== markup) {
        previousMarkup = markup;
        const focused = Array.from(list.querySelectorAll('a'));
        const focusedIndex = focused.indexOf(document.activeElement);
        const focusedLink = focused[focusedIndex]?.getAttribute('href');
        list.innerHTML = markup;
        if (focusedLink) {
          const links = Array.from(list.querySelectorAll('a'));
          const replacement = links[focusedIndex]?.getAttribute('href') === focusedLink
            ? links[focusedIndex]
            : links.find(link => link.getAttribute('href') === focusedLink);
          replacement?.focus({ preventScroll: true });
        }
      }
      live.textContent = stream.readyState === EventSource.OPEN ? 'Live' : 'Reconnecting…';
    } else {
      live.textContent = 'Fabro unavailable. Retrying…';
    }
  } catch {
    live.textContent = 'Connection lost. Retrying…';
  } finally {
    loading = false;
    if (!signedOut && search !== window.location.search) refresh();
    else if (pending) schedule();
  }
}

list.addEventListener('click', event => {
  const link = event.target.closest('.room-switch a');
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
  if (!signedOut) live.textContent = 'Reconnecting…';
  schedule();
});
const poll = setInterval(schedule, 20000);
