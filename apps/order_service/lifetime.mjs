const lifetimeMs = 30_000;

// TLS wraps the original socket between "connection" and "request". The
// local/remote endpoint pair identifies both views, including handshake time.
const key = socket => JSON.stringify([
  socket.localAddress, socket.localPort, socket.remoteAddress, socket.remotePort,
]);

export function trackConnections(server, tls) {
  const sockets = new WeakMap();
  const handshakes = new Map();
  const live = new Set();
  let stopping = false;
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
    if (stopping) return socket.destroy();
    const id = tls && key(socket);
    const until = performance.now() + lifetimeMs;
    const pending = new Map();
    let reading = false;
    const readers = [];
    let accepting = true;
    let draining = false;
    let timer = setTimeout(retire, lifetimeMs);

    function retire(shutdown = false) {
      if (draining) return;
      accepting = false;
      draining = true;
      if (!shutdown) counts.expired++;
      clearTimeout(timer);
      if (!pending.size) return socket.destroy();

      // Only previously admitted work may drain. Never restart a job clock.
      if (!shutdown) counts.draining++;
      let last, deadline = 0;
      for (const [response, end] of pending) {
        last = response;
        deadline = Math.max(deadline, end);
      }
      if (!last.headersSent) last.setHeader("Connection", "close");
      timer = setTimeout(() => {
        if (!shutdown) counts.drainTimeout++;
        socket.destroy();
      }, Math.max(0, Math.ceil(deadline - performance.now())));
    }

    const connection = {
      accepts() {
        if (performance.now() >= until) retire();
        return accepting && !socket.destroyed;
      },
      // Stop admitting later pipelined requests after queuing Connection: close
      // without destroying an in-flight reply or distorting expiry counters.
      closing() {
        accepting = false;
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
        if (now >= until) retire();
        return now < pending.get(response);
      },
      finished(response) {
        if (pending.delete(response) && draining && pending.size === 0) {
          // Keep the hard drain timer until TCP closes, even for a stalled reader.
          if (!socket.destroyed) socket.destroySoon();
        }
      },
    };
    sockets.set(socket, connection);
    live.add(retire);
    if (tls) handshakes.set(id, connection);
    socket.once("close", () => {
      clearTimeout(timer);
      live.delete(retire);
      if (tls && handshakes.get(id) === connection) handshakes.delete(id);
    });
  });

  return {
    stopAdmission() {
      stopping = true;
      for (const retire of live) retire(true);
    },
    lookup: socket => sockets.get(socket),
    counters: () => ({ ...counts }),
    liveSockets: () => live.size,
  };
}
