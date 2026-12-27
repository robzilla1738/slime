import http from "node:http";

export const BURST_SIZE = 80;

export function httpCall(port, path, body, { method, agent = false, timeoutMs = 5000, burst, timing, onConnected } = {}) {
  const payload = body === undefined ? undefined : JSON.stringify(body);
  const headers = payload === undefined ? {} : {
    "Content-Type": "application/json",
    "Content-Length": Buffer.byteLength(payload),
  };
  return new Promise((resolve, reject) => {
    const started = performance.now();
    if (timing) timing.startedMs = started - burst.start;
    let connectedAt, localPort;
    const req = http.request({
      host: "127.0.0.1",
      port,
      path,
      method: method ?? (payload === undefined ? "GET" : "POST"),
      headers,
      agent,
    }, (res) => {
      const chunks = [];
      res.on("data", (c) => chunks.push(c));
      res.on("end", () => resolve([res.statusCode, Buffer.concat(chunks).toString("utf8")]));
      res.on("error", failed);
    });
    req.once("socket", socket => {
      function connected() {
        localPort = socket.localPort;
        connectedAt = performance.now();
        onConnected?.(socket, started, connectedAt);
        if (timing) timing.connectedMs = connectedAt - burst.start;
        if (burst) {
          if (!req.reusedSocket) burst.fresh.add(socket);
          burst.ports?.set(body.req_id, localPort);
          burst.lastConnectMs = Math.round(connectedAt - burst.start);
        }
      }
      if (socket.connecting) socket.once("connect", connected);
      else connected();
    });
    req.setTimeout(timeoutMs, () => req.destroy(new Error("client_timeout")));
    req.on("error", failed);
    function failed(error) {
      error.reusedSocket = req.reusedSocket;
      error.startedAtMs = Math.round(performance.timeOrigin + started);
      error.elapsedMs = Math.round(performance.now() - started);
      error.connectMs = connectedAt == null ? null : Math.round(connectedAt - started);
      error.localPort = localPort;
      error.bytesRead = req.socket?.bytesRead;
      error.bytesWritten = req.socket?.bytesWritten;
      reject(error);
    }
    if (payload !== undefined) req.write(payload);
    req.end();
  });
}
