export type ServerEnv = {
  port: number;
  nodeEnv: "development" | "test" | "production";
  bridge?: { url: URL; token: string };
};

export function readEnv(source: NodeJS.ProcessEnv = process.env): ServerEnv {
  const rawPort = source.PORT;
  const parsedPort = Number(rawPort);

  if (!Number.isInteger(parsedPort) || parsedPort < 10000 || parsedPort > 59999) {
    throw new Error("PORT must be an integer from 10000 to 59999");
  }

  const nodeEnv = source.NODE_ENV ?? "development";
  if (nodeEnv !== "development" && nodeEnv !== "test" && nodeEnv !== "production") {
    throw new Error("NODE_ENV must be development, test, or production");
  }

  const token = source.APIBOND_BRIDGE_TOKEN;
  const address = source.APIBOND_BRIDGE_URL;
  let bridge: ServerEnv["bridge"];
  if (token !== undefined) {
    if (!address || !/^[\w-]{43}$/.test(token)) {
      throw new Error("Set APIBOND_BRIDGE_URL and a generated APIBOND_BRIDGE_TOKEN together");
    }
    const url = new URL(address);
    if (url.protocol !== "http:" || url.pathname !== "/" || url.search || url.hash || url.username || url.password) {
      throw new Error("APIBOND_BRIDGE_URL must be a bare HTTP origin");
    }
    bridge = { url, token };
  }

  return {
    port: parsedPort,
    nodeEnv,
    bridge
  };
}
