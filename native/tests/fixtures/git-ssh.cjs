const fs = require("node:fs");
const path = require("node:path");
const { spawn } = require("node:child_process");
const { Server, utils } = require("ssh2");
const git = process.argv[2];
const permitted = utils.parseKey(fs.readFileSync(path.join(__dirname, "client.pub")));
const server = new Server({hostKeys:[fs.readFileSync(path.join(__dirname, "host"))]}, client => {
  client.on("error", () => {});
  client.on("authentication", context => {
    if (context.username !== "fixture" || context.method !== "publickey" ||
        context.key.algo !== permitted.type || !context.key.data.equals(permitted.getPublicSSH())) {
      context.reject(); return;
    }
    if (!context.signature || permitted.verify(context.blob, context.signature, context.hashAlgo) === true) context.accept();
    else context.reject();
  });
  client.on("session", accept => {
    const session = accept();
    session.on("exec", (accept, reject, info) => {
      const commands = {
        "git-upload-pack '/seed.git'": "upload-pack",
        "git-receive-pack '/seed.git'": "receive-pack",
      };
      if (!Object.hasOwn(commands, info.command)) { reject(); return; }
      const stream = accept();
      const child = spawn(git, [commands[info.command], path.join(__dirname, "seed.git")], {cwd: __dirname});
      stream.pipe(child.stdin).on("error", () => {});
      child.stdout.pipe(stream, {end: false});
      child.stderr.pipe(stream.stderr, {end: false});
      child.on("close", code => { stream.exit(code ?? 1); stream.end(); });
      stream.on("close", () => child.kill());
    });
  });
});
server.listen(0, "127.0.0.1", () => fs.writeFileSync(path.join(__dirname, "port"), String(server.address().port)));
