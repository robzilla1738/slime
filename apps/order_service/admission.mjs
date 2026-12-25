// Keep the wait list cancellable on the HTTP thread. Free slots hold no live
// HTTP objects. On worker acknowledgement, drain all waiting slots into one
// bounded group-commit batch using only an integer message across threads.
export function writerQueue(worker, arena, reply) {
  const { capacity, ring } = arena;
  const free = [];
  for (let i = capacity - 1; i >= 0; i--) free.push(i);
  const waitingRes = [];
  const waitingSlot = [];
  const waitingIdxByRes = new Map();
  const activeRes = new Array(capacity);
  const activeSlotByRes = new Map();
  const completedRes = new Array(capacity);
  const completedStatus = new Int32Array(capacity);
  const completedBody = new Array(capacity);
  const abandoned = Symbol("awaiting writer acknowledgement");
  let activeCount = 0;
  let abandonedCount = 0;

  function dispatchWaiting() {
    const count = waitingRes.length;
    if (!count) return;
    activeCount = count;
    for (let i = 0; i < count; i++) {
      const response = waitingRes[i];
      const slot = waitingSlot[i];
      arena.resetCancel(slot);
      ring[i] = slot;
      activeRes[i] = response;
      waitingIdxByRes.delete(response);
      activeSlotByRes.set(response, slot);
    }
    waitingRes.length = 0;
    waitingSlot.length = 0;
    worker.postMessage(count);
  }

  worker.on("message", count => {
    let completedCount = 0;
    for (let i = 0; i < count; i++) {
      const slot = ring[i];
      const response = activeRes[i];
      activeRes[i] = undefined;
      if (response === abandoned) {
        abandonedCount--;
        free.push(slot);
      } else {
        activeSlotByRes.delete(response);
        const { status, body } = arena.readReply(slot);
        free.push(slot);
        completedRes[completedCount] = response;
        completedStatus[completedCount] = status;
        completedBody[completedCount] = body;
        completedCount++;
      }
    }
    activeCount = 0;
    dispatchWaiting();
    for (let i = 0; i < completedCount; i++) {
      const response = completedRes[i];
      const body = completedBody[i];
      completedRes[i] = undefined;
      completedBody[i] = undefined;
      reply(response, completedStatus[i], body);
    }
  });

  return {
    counts: () => ({
      waiting: waitingRes.length,
      active: activeCount,
      abandoned: abandonedCount > 0,
    }),
    reserve() {
      return free.length ? free.pop() : -1;
    },
    release(slot) {
      free.push(slot);
    },
    enqueue(response, slot) {
      waitingIdxByRes.set(response, waitingRes.length);
      waitingRes.push(response);
      waitingSlot.push(slot);
      if (activeCount === 0) dispatchWaiting();
    },
    cancel(response) {
      const slot = activeSlotByRes.get(response);
      if (slot !== undefined) {
        activeSlotByRes.delete(response);
        arena.cancel(slot);
        for (let i = 0; i < activeCount; i++) {
          if (activeRes[i] === response) {
            activeRes[i] = abandoned;
            abandonedCount++;
            return;
          }
        }
        return;
      }
      const idx = waitingIdxByRes.get(response);
      if (idx === undefined) return;
      waitingIdxByRes.delete(response);
      free.push(waitingSlot[idx]);
      waitingRes.splice(idx, 1);
      waitingSlot.splice(idx, 1);
      for (let i = idx; i < waitingRes.length; i++) {
        waitingIdxByRes.set(waitingRes[i], i);
      }
    },
  };
}
