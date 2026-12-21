const fs = require("node:fs");
const https = require("node:https");
const path = require("node:path");
const { createHash } = require("node:crypto");
const { spawn } = require("node:child_process");
const root = __dirname;
const gitBackend = process.argv[2];
const server = https.createServer({
  cert: fs.readFileSync(path.join(root, "server.pem")),
  key: fs.readFileSync(path.join(root, "key.pem"))
}, (request, response) => {
  const url = new URL(request.url, "https://localhost");
  if (url.pathname === "/lfs.git/info/lfs/objects/batch") {
    const chunks = [];
    request.on("data", data => chunks.push(data));
    request.on("end", () => {
      const batch = JSON.parse(Buffer.concat(chunks));
      response.setHeader("Content-Type", "application/vnd.git-lfs+json");
      const base = "https://127.0.0.1:" + server.address().port;
      const objects = batch.objects.map(object => {
        if (batch.operation === "upload" && /^[0-9a-f]{64}$/.test(object.oid)) {
          return {
            ...object,
            actions: { upload: { href: base + "/upload-lfs/" + object.oid } },
          };
        }
        return {
          ...object,
          actions: { download: { href: base + "/download-lfs/" + object.oid } },
        };
      });
      response.end(JSON.stringify({transfer: "basic", objects}));
    });
    return;
  }
  if (url.pathname === "/lfs.git/info/lfs/locks/verify") {
    const locked = fs.existsSync(path.join(root, "lock-lfs"));
    response.setHeader("Content-Type", "application/vnd.git-lfs+json");
    response.end(JSON.stringify({
      ours: [],
      theirs: locked ? [{id: "fixture-lock", path: "asset.bin", owner: {name:"another fixture client"}}] : [],
    }));
    return;
  }
  if (request.method === "PUT" && /^\/upload-lfs\/[0-9a-f]{64}$/.test(url.pathname)) {
    const chunks = [];
    request.on("data", data => chunks.push(data));
    request.on("end", () => {
      const payload = Buffer.concat(chunks);
      const expected = url.pathname.split("/").at(-1);
      if (createHash("sha256").update(payload).digest("hex") !== expected) {
        response.writeHead(422).end();
        return;
      }
      if (fs.existsSync(path.join(root, "stall-lfs"))) {
        fs.writeFileSync(path.join(root, "lfs-transfer-started"), "");
        return;
      }
      fs.writeFileSync(path.join(root, "uploaded-lfs"), payload);
      fs.mkdirSync(path.join(root, "lfs-objects"), { recursive: true });
      fs.writeFileSync(path.join(root, "lfs-objects", expected), payload);
      response.writeHead(200).end();
    });
    return;
  }
  if (/^\/download-lfs\/[0-9a-f]{64}$/.test(url.pathname)) {
    const oid = url.pathname.split("/").at(-1);
    const object = path.join(root, "lfs-objects", oid);
    const data = fs.readFileSync(fs.existsSync(object) ? object : path.join(root, "asset.bin"));
    if (createHash("sha256").update(data).digest("hex") !== oid) {
      response.writeHead(404).end();
      return;
    }
    response.setHeader("Content-Length", data.length);
    response.end(data);
    return;
  }
  if (url.pathname.startsWith("/redirect.git/")) {
    response.writeHead(302, {location: request.url.replace("/redirect.git/", "/seed.git/")});
    response.end();
    return;
  }
  if (url.pathname.startsWith("/stall.git/")) {
    fs.writeFileSync(path.join(root, "stall-started"), "");
    return;
  }
  if (url.pathname.startsWith("/private.git/") && !request.headers.authorization) {
    response.writeHead(401, {"WWW-Authenticate": "Basic realm=fixture"});
    response.end();
    return;
  }
  const child = spawn(gitBackend, [], {env: {
    ...process.env,
    GIT_PROJECT_ROOT: root,
    GIT_HTTP_EXPORT_ALL: "1",
    PATH_INFO: url.pathname.replace("/private.git/", "/seed.git/").replace("/slow.git/", "/seed.git/"),
    REQUEST_METHOD: request.method,
    QUERY_STRING: url.search.slice(1),
    CONTENT_TYPE: request.headers["content-type"] || "",
    CONTENT_LENGTH: request.headers["content-length"] || "",
    REMOTE_USER: "fixture",
  }});
  const parts = [];
  child.stdout.on("data", chunk => parts.push(chunk));
  child.stderr.on("data", () => {});
  child.on("error", () => response.writeHead(502).end());
  child.on("close", status => {
    if (response.destroyed || response.writableEnded) return;
    if (status !== 0) { response.writeHead(502).end(); return; }
    const data = Buffer.concat(parts);
    const end = data.indexOf("\r\n\r\n");
    if (end < 0) { response.writeHead(502).end(); return; }
    for (const line of data.subarray(0, end).toString().split("\r\n")) {
      const [name, value] = line.split(/: (.*)/s);
      if (name.toLowerCase() === "status") response.statusCode = Number.parseInt(value, 10);
      else response.setHeader(name, value);
    }
    if (url.pathname.startsWith("/slow.git/") && request.method === "POST") {
      const payload = data.subarray(end + 4);
      response.setHeader("Content-Length", payload.length);
      response.write(payload.subarray(0, Math.max(1, Math.floor(payload.length / 2))));
      fs.writeFileSync(path.join(root, "transfer-started"), "");
      return;
    }
    response.end(data.subarray(end + 4));
  });
  request.pipe(child.stdin).on("error", () => {});
  response.on("close", () => child.kill());
});
server.listen(0, "127.0.0.1", () => fs.writeFileSync(path.join(root, "port"), String(server.address().port)));


