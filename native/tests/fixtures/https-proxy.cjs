const http = require("node:http");
const net = require("node:net");
const fs = require("node:fs");
const path = require("node:path");
const port = Number(process.argv[2]);
const proxy = http.createServer();
proxy.on("connect", (request, client, head) => {
  client.on("error", () => {});
  if (request.url !== "127.0.0.1:" + port) { client.end("HTTP/1.1 403 Forbidden\r\n\r\n"); return; }
  if (!request.headers["proxy-authorization"]?.startsWith("Basic ")) {
    client.end("HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=fixture\r\nConnection: close\r\n\r\n");
    return;
  }
  const upstream = net.connect(port, "127.0.0.1", () => {
    fs.writeFileSync(path.join(__dirname, "proxy-authenticated"), "");
    client.write("HTTP/1.1 200 Connection Established\r\n\r\n");
    if (head.length) upstream.write(head);
    client.pipe(upstream).pipe(client);
  });
  upstream.on("error", () => client.destroy());
  client.on("close", () => upstream.destroy());
});
proxy.listen(0, "127.0.0.1", () => fs.writeFileSync(path.join(__dirname, "proxy-port"), String(proxy.address().port)));
