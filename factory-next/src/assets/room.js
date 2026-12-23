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
  timer = undefined;
  if (loading) {
    pending = true;
    return;
  }
  loading = true;
  try {
    const response = await fetch('/room/runs' + window.location.search);
    if (response.status === 401) {
      signedOut = true;
      clearInterval(poll);
      stream.close();
      live.textContent = 'Session expired. Reload to sign in.';
    } else if (response.ok) {
      const markup = await response.text();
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
    if (pending) {
      pending = false;
      schedule();
    }
  }
}

stream.addEventListener('open', schedule);
stream.addEventListener('refresh', schedule);
stream.addEventListener('error', () => {
  if (!signedOut) live.textContent = 'Reconnecting…';
  schedule();
});
const poll = setInterval(schedule, 20000);
