const board = document.querySelector('#command-room-board');
const connection = document.querySelector('#command-room-connection');
const events = new EventSource('/command-room/events');
let previous;

events.addEventListener('board', ({ data }) => {
  connection.textContent = 'Live · updates automatically';
  if (data === previous) return;
  previous = data;
  const focused = board.contains(document.activeElement) ? document.activeElement.href : null;
  board.innerHTML = data;
  if (focused) {
    Array.from(board.querySelectorAll('a')).find(link => link.href === focused)?.focus({ preventScroll: true });
  }
});
events.onerror = () => {
  connection.textContent = 'Updates interrupted · showing the last snapshot';
};
