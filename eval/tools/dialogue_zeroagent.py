"""Проверка трёх локальных бинарников. Временный ZAM, Vault, proxy, MCP и ответчик SSE."""
import argparse
import asyncio
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import secrets
import subprocess
import tempfile
import threading
from unittest.mock import patch
from urllib.parse import urlsplit
from urllib.request import build_opener, ProxyHandler, Request

import dialogue_clients as clients
import dialogue_http as http
from dialogue_agent import NoRedirect
from dialogue_eval import ROOT
from dialogue_http import require


@contextmanager
def upstream(credential):
    seen = []

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def reply(self, kind, body):
            seen.append((self.path, self.headers.get("Authorization") == "Bearer " + credential))
            self.send_response(200)
            self.send_header("Content-Type", kind)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_GET(self):
            models = dict(data=[dict(id="fixture", context_length=16384)])
            self.reply("application/json", json.dumps(models).encode())

        def do_POST(self):
            request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            require(request["model"] == "fixture" and request["stream"], "wrong model or stream")
            chunks = [({"role": "assistant", "content": "ready"}, None), ({}, "stop")]
            body = ""
            for delta, finish in chunks:
                item = dict(index=0, delta=delta, finish_reason=finish)
                body += "data: " + json.dumps(dict(choices=[item], model="fixture")) + "\n\n"
            self.reply("text/event-stream", (body + "data: [DONE]\n\n").encode())

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            yield f"http://127.0.0.1:{server.server_port}", seen
        finally:
            server.shutdown()
            thread.join()


def command(agent, work, *args, data=b"", token=None):
    env = {k: v for k, v in clients.isolated_env(work).items()
           if not k.upper().startswith(("ZA_", "LLAMA_"))}
    env.update(HOME=str(work), USERPROFILE=str(work), ZA_HOME=str(work / "za"))
    if token:
        env["ZA_MEMORY_TOKEN"] = token
    result = subprocess.run([agent, *args], cwd=work, env=env, input=data,
                            capture_output=True, timeout=50)
    require(result.returncode == 0, f"zero-agent {args[0]} failed ({result.returncode})")
    return result


def gateway(args, work, control, token, solution, send):
    credential = secrets.token_hex(18)
    home = work / "za"
    home.mkdir()
    with upstream(credential) as (base, seen), clients.proxy(
        args.zam, work, control, token, solution, "kimi-code", "normal", {"api.kimi.com": base}
    ) as (endpoint, _):
        key = endpoint.split("/k/")[1]
        for ref, value in [("broker", key), ("provider", credential)]:
            send("POST", "/spaces/knowledge/vault",
                 dict(title=ref, data=dict(type="token"), secret=value), {})
        config = f"""[memory]
url = "{control[0].removesuffix('/api/v1')}"
[models]
[[models.endpoints]]
id = "cloud"
backend = "openai_compatible"
model = "fixture"
base_url = "https://api.kimi.com/coding/v1"
key_ref = "provider"
zam_proxy = {{port={urlsplit(endpoint).port},key_ref="broker"}}
"""
        (home / "config.toml").write_text(config, encoding="utf8", newline="\n")
        result = command(args.agent, work, "ask", "--model", "cloud", "hi", token=token["plaintext"])
        require(result.stdout.strip() == b"ready", "unexpected streamed text")
        require(seen == [("/coding/v1/models", True), ("/coding/v1/chat/completions", True)],
                "unexpected requests or authorization")
        buffers = [result.stdout, result.stderr]
        buffers.extend(p.read_bytes() for p in home.rglob("*") if p.is_file())
        for secret in (credential, key, token["plaintext"]):
            require(not any(secret.encode() in b for b in buffers), "secret in agent files or output")
        return {"authorized_requests": len(seen), "stream": True, "secrets_found": 0}


async def adapter(agent, work, control, token, solution):
    opener = build_opener(ProxyHandler({}), NoRedirect)
    endpoint = control[0].removesuffix("/api/v1") + "/mcp"
    headers = {"Authorization": "Bearer " + token["plaintext"], "Content-Type": "application/json",
               "Accept": "application/json, text/event-stream", "X-Zam-Solution": solution}
    calls = []

    class Session:
        def rpc(self, method, params):
            body = dict(jsonrpc="2.0", id=1, method=method, params=params)
            req = Request(endpoint, data=json.dumps(body).encode(), headers=headers)
            with opener.open(req, timeout=10) as response:
                return json.load(response)["result"]

        async def list_tools(self, cursor=None):
            return self.rpc("tools/list", {} if cursor is None else dict(cursor=cursor))

        async def call_tool(self, name, arguments):
            require(name == "memory_search", "unexpected MCP operation")
            calls.append(name)
            return self.rpc("tools/call", dict(name=name, arguments=arguments))

    session = Session()
    catalog = await session.list_tools()
    require("nextCursor" not in catalog or catalog["nextCursor"] is None, "partial catalog")
    data = json.dumps(catalog).encode()
    args = ("mcp", "adapt", "--service", "test", "--tool", "find=memory_search")
    spec = json.loads(command(agent, work, *args, data=data).stdout)
    require(list(spec["manifest"]["tools"]) == ["find"], "incorrect exports")
    source = command(agent, work, *args, "--format", "python", data=data).stdout
    scope = {}
    exec(compile(source, "<fixture-adapter>", "exec"), scope)
    query = dict(query="fixture", rerank="off")

    async def allow(service, name, arguments, fingerprint):
        return (service, name, arguments, fingerprint) == ("test", "memory_search", query, spec["blake3"])

    result = await scope["call"](session, "test", "find", query, authorize=allow)
    require(calls == ["memory_search"] and result["content"], "expected one read")
    return {"catalog": len(catalog["tools"]), "calls": calls}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("server", "zam", "agent"):
        parser.add_argument("--" + name, required=True, type=lambda s: Path(s).resolve(strict=True))
    args = parser.parse_args()
    (ROOT / "target").mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(dir=ROOT / "target") as d:
        work = Path(d)
        with patch.object(http, "ROOT", work), http.isolated_server(args.server, control=True) as control:
            token, solution, send = clients.project(control, "kimi-code", "normal")
            report = gateway(args, work, control, token, solution, send)
            report["mcp"] = asyncio.run(adapter(args.agent, work, control, token, solution))
            print(json.dumps(report))


if __name__ == "__main__":
    main()
