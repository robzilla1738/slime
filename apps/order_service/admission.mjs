// Keep the wait list cancellable on the HTTP thread. Only the active job
// crosses into the worker. Its flag is reused strictly after acknowledgement.
export function writerQueue(worker, capacity, cancelled, reply) {
  const waiting = new Map();
  const abandoned = Symbol("awaiting writer acknowledgement");
  let active;

  function dispatch(response, job) {
    Atomics.store(cancelled, 0, 0);
    active = response;
    worker.postMessage(job);
  }

  worker.on("message", ({ status, body }) => {
    const completed = active;
    active = undefined;
    if (waiting.size) {
      const [response, job] = waiting.entries().next().value;
      waiting.delete(response);
      dispatch(response, job);
    }
    if (completed !== abandoned) reply(completed, status, body);
  });

  return {
    counts: () => ({
      waiting: waiting.size, active: active === undefined ? 0 : 1, abandoned: active === abandoned,
    }),
    admit(response, job) {
      if (!active) dispatch(response, job);
      else if (waiting.size < capacity - 1) waiting.set(response, job);
      else return false;
      return true;
    },
    cancel(response) {
      if (response === active) {
        // Release the HTTP object graph now. The transaction still owns its
        // slot until the writer confirms rollback or a possibly lost commit.
        active = abandoned;
        Atomics.store(cancelled, 0, 1);
      } else {
        waiting.delete(response);
      }
    },
  };
}
