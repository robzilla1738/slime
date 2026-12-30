export const PROVIDER_INTERFACE = "slime.host.v1";

function assertServiceContract(svc) {
  for (const method of ["health", "readiness", "metrics", "drain", "shutdown"]) {
    if (typeof svc[method] !== "function") {
      throw new TypeError(`service missing required ${PROVIDER_INTERFACE} method: ${method}`);
    }
  }
}

export class NativeProcessProvider {
  constructor(service, config) {
    assertServiceContract(service);
    this.mode = "native";
    this.interface = PROVIDER_INTERFACE;
    this.service = service;
    this.config = config;
    this.initialized = false;
  }

  async init() {
    if (typeof this.service.init === "function") await this.service.init();
    this.initialized = true;
    return this.describe();
  }

  handleRequest(req) {
    return this.service.handleRequest(req);
  }

  health() {
    return this.service.health();
  }

  readiness() {
    return this.service.readiness();
  }

  metrics() {
    return this.service.metrics();
  }

  drain() {
    return this.service.drain();
  }

  shutdown() {
    return this.service.shutdown();
  }

  describe() {
    return {
      interface: this.interface,
      mode: this.mode,
      initialized: this.initialized,
      service: this.config.service,
      version: this.config.version,
      signals: ["SIGHUP", "SIGTERM", "SIGINT"],
      endpoints: { health: "/health", readiness: "/ready", metrics: "/metrics" },
    };
  }
}

export class ContainerProvider extends NativeProcessProvider {
  constructor(service, config) {
    super(service, config);
    this.mode = "container";
  }

  describe() {
    return {
      ...super.describe(),
      oci: {
        base: "scratch",
        uid: 65532,
        gid: 65532,
        readonlyRootfs: true,
        noNewPrivileges: true,
        stopSignal: "SIGTERM",
      },
    };
  }
}

export class RequestDrivenProvider extends NativeProcessProvider {
  constructor(service, config) {
    super(service, config);
    this.mode = "request-driven";
    this.draining = false;
  }

  async drain() {
    this.draining = true;
    return super.drain();
  }

  readiness() {
    if (this.draining) {
      return { status: 503, body: { ready: false, draining: true, mode: this.mode } };
    }
    return super.readiness();
  }

  async handleRequest(req) {
    if (this.draining) {
      return { status: 503, headers: { "content-type": "application/json" }, body: '{"error":"draining"}' };
    }
    return this.service.handleRequest(req);
  }

  describe() {
    return {
      ...super.describe(),
      signals: ["drain", "shutdown"],
      statelessInvocation: true,
      maxConcurrency: this.config.queueCapacity,
    };
  }
}

export function createHostProvider(mode, service, config) {
  switch (mode) {
    case "native":
      return new NativeProcessProvider(service, config);
    case "container":
      return new ContainerProvider(service, config);
    case "request-driven":
      return new RequestDrivenProvider(service, config);
    default:
      throw new Error(`unsupported host provider mode: ${mode}`);
  }
}
