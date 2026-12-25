const lifetimeMs = 30_000;

// TLS wraps the original socket between "connection" and "request". The
// local/remote endpoint pair identifies both views, including handshake time.
const key = socket => JSON.stringify([
  socket.localAddress, socket.localPort, socket.remoteAddress, socket.remotePort,
]);

export function trackConnections(server, tls) {
  const sockets = new WeakMap();
  const handshakes = new Map();
  if (tls) {
    server.on("secureConnection", socket => {
      const id = key(socket);
      const connection = handshakes.get(id);
      handshakes.delete(id);
      if (connection) sockets.set(socket, connection);
      else socket.destroy();
    });
  }
  const counts = { expired: 0, draining: 0, drainTimeout: 0 };

  server.on("connection", socket => {
    const id = tls && key(socket);
    const until = performance.now() + lifetimeMs;
    const pending = new Map();
    let reading = false;
    const readers = [];
    let expired = false;
    let timer = setTimeout(expire, lifetimeMs);

    function expire() {
      if (expired) return;
      expired = true;
      counts.expired++;
      clearTimeout(timer);
      if (!pending.size) return socket.destroy();

      // Only previously admitted work may drain. Never restart a job clock.
      counts.draining++;
      let last, deadline = 0;
      for (const [response, end] of pending) {
        last = response;
        deadline = Math.max(deadline, end);
      }
      if (!last.headersSent) last.setHeader("Connection", "close");
      timer = setTimeout(() => {
        counts.drainTimeout++;
        socket.destroy();
      }, Math.max(0, Math.ceil(deadline - performance.now())));
    }

    const connection = {
      accepts() {
        if (performance.now() >= until) expire();
        return !expired && !socket.destroyed;
      },
      // The HTTP parser can emit several requests before a preceding
      // body's async iterator completes. Only overlapping requests wait.
      beginRead() {
        if (reading) return new Promise(resolve => readers.push(resolve));
        reading = true;
      },
      endRead() {
        if (readers.length) readers.shift()();
        else reading = false;
      },
      admitted(response, deadline) {
        pending.set(response, deadline);
      },
      beforeDeadline(response) {
        const now = performance.now();
        if (now >= until) expire();
        return now < pending.get(response);
      },
      finished(response) {
        if (pending.delete(response) && expired && pending.size === 0) {
          // Keep the hard drain timer until TCP closes, even for a stalled reader.
          if (!socket.destroyed) socket.destroySoon();
        }
      },
    };
    sockets.set(socket, connection);
    if (tls) handshakes.set(id, connection);
    socket.once("close", () => {
      clearTimeout(timer);
      if (tls && handshakes.get(id) === connection) handshakes.delete(id);
    });
  });

  return {
    lookup: socket => sockets.get(socket),
    counters: () => ({ ...counts }),
  };
}
