// One record at a time over a server cursor: the iterator of `@shamir/client`,
// with the numbers and errors of this package.

'use strict';

const { publicNumbers } = require('../numeric.js');

/**
 * `executor` is a promise of the client's executor; `query` is already copied.
 * The signal ends the page fetches, never the closing `cancel_cursor`.
 */
function cursorStream({ CursorIterator, executor, ownError, db, query, pageSize, signal }) {
  const cursor = new CursorIterator(async (request) => {
    const plain = await executor;
    return (request.op === 'cancel_cursor' ? plain : plain.withSignal(signal)).request(request);
  }, db, query, pageSize);
  return {
    get cursorId() {
      return publicNumbers(cursor.cursorId);
    },
    async next() {
      try {
        const step = await cursor.next();
        return step.done ? step : { done: false, value: publicNumbers(step.value) };
      } catch (error) {
        // A handle the server has dropped is not cancelled again.
        if (error?.code === 'cursor_not_found' || error?.code === 'cursor_expired') cursor.terminate();
        throw ownError(error);
      }
    },
    /** Records per page for every fetch from now on. */
    setPageSize(size) {
      cursor.setPageSize(size);
      return this;
    },
    async return() {
      try {
        return await cursor.return();
      } catch (error) {
        throw ownError(error);
      }
    },
    async close() {
      try {
        await cursor.close();
      } catch (error) {
        throw ownError(error);
      }
    },
    /** Stop here without telling the server. */
    terminate: () => cursor.terminate(),
    [Symbol.asyncIterator]() {
      return this;
    },
  };
}

module.exports = { cursorStream };
