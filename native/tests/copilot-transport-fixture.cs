using System;
using System.Collections.Generic;
using System.IO;
using System.Text;
using System.Web.Script.Serialization;

// An offline stdio peer for the normal application's SDK-managed process.
public static class CopilotTransportFixture
{
    private static readonly JavaScriptSerializer Json = new JavaScriptSerializer();

    public static int Main(string[] args)
    {
        string directory = AppDomain.CurrentDomain.BaseDirectory;
        if (args.Length == 2 && args[0] == "open")
        {
            if (!Path.IsPathRooted(args[1]) || !Directory.Exists(args[1]) ||
                Environment.GetEnvironmentVariable("DESKTOP_NATIVE_COPILOT_TOKEN") != null ||
                Environment.GetEnvironmentVariable("GH_TOKEN") != null)
                return 4;
            File.WriteAllText(Path.Combine(directory, "copilot-app-handoff"), Path.GetFullPath(args[1]));
            return 0;
        }
        if (Environment.GetEnvironmentVariable("COPILOT_SDK_AUTH_TOKEN") != "controlled-copilot-token" ||
            Environment.GetEnvironmentVariable("GH_TOKEN") != null ||
            Environment.GetEnvironmentVariable("COPILOT_TELEMETRY_DISABLED") != "true" ||
            Environment.GetEnvironmentVariable("COPILOT_DISABLE_KEYTAR") != "1" ||
            Directory.GetParent(Environment.CurrentDirectory).FullName !=
                Directory.GetParent(Environment.GetEnvironmentVariable("COPILOT_HOME")).FullName ||
            Directory.Exists(Path.Combine(Environment.CurrentDirectory, ".git")))
        {
            return 2;
        }
        File.WriteAllText(Path.Combine(directory, "runtime-started"), "isolated");
        Stream input = Console.OpenStandardInput();
        Stream output = Console.OpenStandardOutput();
        for (;;)
        {
            string frame = ReadFrame(input);
            if (frame == null)
                return 0;
            var request = Json.Deserialize<Dictionary<string, object>>(frame);
            string method = (string)request["method"];
            object result;
            switch (method)
            {
                case "$/cancelRequest":
                    continue;
                case "connect":
                    result = new { ok = true, protocolVersion = 4, version = "1.0.129", runtimeHostConfiguration = true };
                    break;
                case "status.get":
                    result = new { protocolVersion = 4, version = "1.0.129" };
                    break;
                case "auth.getStatus":
                    result = new { isAuthenticated = true, authType = "token", host = "https://github.com", login = "fixture-account" };
                    break;
                case "account.getQuota":
                    result = new { quotaSnapshots = new Dictionary<string, object> {
                        {"premium_interactions", new {
                            entitlementRequests = 100, isUnlimitedEntitlement = false, overage = 0,
                            overageAllowedWithExhaustedQuota = false, remainingPercentage = 40,
                            usageAllowedWithExhaustedQuota = false, usedRequests = 60
                        }}
                    }};
                    break;
                case "session.create":
                    File.WriteAllText(Path.Combine(directory, "session-create.json"), frame);
                    var create = (Dictionary<string, object>)request["params"];
                    result = new { sessionId = create.ContainsKey("sessionId") ? create["sessionId"] : "fixture-session" };
                    break;
                case "session.options.update":
                case "session.detach":
                    result = new { success = true };
                    break;
                case "runtime.shutdown":
                    result = new { };
                    break;
                case "session.sendAndWait":
                    File.WriteAllText(Path.Combine(directory, "model-request.json"), frame);
                    var parameters = (Dictionary<string, object>)request["params"];
                    string prompt = (string)parameters["prompt"];
                    int start = prompt.IndexOf("\n\n", StringComparison.Ordinal);
                    var payload = Json.Deserialize<Dictionary<string, object>>(prompt.Substring(start + 2));
                    string mode = File.ReadAllText(Path.Combine(directory, "mode")).Trim();
                    if (payload.ContainsKey("files") && mode == "wait-conflict")
                    {
                        File.WriteAllText(Path.Combine(directory, "waiting-conflict"), "");
                        continue;
                    }
                    if (payload.ContainsKey("units") && mode == "wait-plan")
                    {
                        File.WriteAllText(Path.Combine(directory, "waiting-plan"), "");
                        continue;
                    }
                    string proposal = Suggestion(prompt, payload, mode);
                    result = new { aborted = false, messageId = "user-1", response = new {
                        type = "assistant.message", id = "assistant-event", timestamp = "2026-12-19T00:00:00Z",
                        data = new { messageId = "assistant-1", originatingMessageId = "user-1", content = proposal }
                    }};
                    break;
                default:
                    File.WriteAllText(Path.Combine(directory, "unexpected-method"), method);
                    return 3;
            }
            if (request.ContainsKey("id"))
                WriteFrame(output, Json.Serialize(new { jsonrpc = "2.0", id = request["id"], result = result }));
        }
    }

    private static string Suggestion(string prompt, Dictionary<string, object> payload, string mode)
    {
        if (prompt.StartsWith("Write a concise Git commit title", StringComparison.Ordinal))
            return Json.Serialize(new { title = "Suggested test message", description = "Controlled draft body" });
        if (payload.ContainsKey("files"))
        {
            var files = (System.Collections.IList)payload["files"];
            var resolutions = new List<object>();
            for (int i = 0; i < files.Count; i++)
            {
                if (mode == "selective-conflicts" && i == 2)
                    continue;
                var file = (Dictionary<string, object>)files[i];
                resolutions.Add(new {
                    snapshotId = file["snapshotId"],
                    action = "resolve",
                    reasoning = "Combine the two reviewed edits.",
                    hunks = new[] { new { id = 1, text = "Combined fixture resolution " + (i + 1) + "\n" } }
                });
            }
            resolutions.Reverse();
            return Json.Serialize(new { resolutions = resolutions });
        }
        if (mode == "uncertain")
            return Json.Serialize(new { result = new {
                kind = "uncertain-boundaries", snapshotId = payload["snapshotId"],
                title = "Reviewed fallback commit", description = "Keep selected edits together.",
                commits = new object[0]
            }});
        return Json.Serialize(new { result = new {
            kind = "plan", snapshotId = payload["snapshotId"], commits = new[] {
                new { title = "First proposed commit", description = "", changeIds = new[] { "change-1" } },
                new { title = "Second proposed commit", description = "", changeIds = new[] { "change-2" } }
            }
        }});
    }

    private static string ReadFrame(Stream input)
    {
        const string separator = "\r\n\r\n";
        var header = new StringBuilder();
        while (!header.ToString().EndsWith(separator, StringComparison.Ordinal))
        {
            int next = input.ReadByte();
            if (next < 0)
                return null;
            header.Append((char)next);
            if (header.Length > 256)
                throw new InvalidDataException("Unexpected fixture header.");
        }
        int size = int.Parse(header.ToString().Split(':')[1].Trim());
        if (size < 1 || size > 1024 * 1024)
            throw new InvalidDataException("Unexpected fixture frame size.");
        byte[] bytes = new byte[size];
        for (int offset = 0; offset < size;)
        {
            int count = input.Read(bytes, offset, size - offset);
            if (count == 0)
                throw new EndOfStreamException();
            offset += count;
        }
        return Encoding.UTF8.GetString(bytes);
    }

    private static void WriteFrame(Stream output, string content)
    {
        byte[] bytes = Encoding.UTF8.GetBytes(content);
        byte[] header = Encoding.ASCII.GetBytes("Content-Length: " + bytes.Length + "\r\n\r\n");
        output.Write(header, 0, header.Length);
        output.Write(bytes, 0, bytes.Length);
        output.Flush();
    }
}
