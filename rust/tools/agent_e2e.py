"""End-to-end check of the agent link: a real StreamFLOW window driven by `streamflow mcp`, as Claude Desktop would.

usage: python rust/tools/agent_e2e.py <streamflow.exe> <folder with Unstained.fcs and dual-stain-pe-fitc.fcs> <out.png>
Opens a window (with its own user folder, so a real setup is untouched), runs a few commands including a
screenshot, undoes the gate and closes the window. Needs no third-party Python packages."""
import json, os, subprocess, sys, time, base64, shutil
exe, data_dir, out_png = sys.argv[1], sys.argv[2], sys.argv[3]
user = os.path.join(os.environ["TEMP"], "sf-agent-userdir")
shutil.rmtree(user, ignore_errors=True)
env = dict(os.environ, STREAMFLOW_USER_DIR=user)
app = subprocess.Popen([exe, os.path.join(data_dir, "Unstained.fcs"), os.path.join(data_dir, "dual-stain-pe-fitc.fcs")], env=env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
link = os.path.join(user, "assistant-bridge.json")
t0 = time.time()
while not os.path.exists(link) and time.time() - t0 < 60:
    time.sleep(0.25)
print("window link after %.1f s, pid in file %s, app pid %d" % (time.time() - t0, json.load(open(link))["pid"] if os.path.exists(link) else None, app.pid))
msgs = [
    {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "e2e", "version": "1"}}},
    {"jsonrpc": "2.0", "method": "notifications/initialized"},
    {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "get_overview", "arguments": {}}},
    {"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "create_gate", "arguments": {"sample": 1, "parent": [], "name": "Cells", "type": "polygon", "x_channel": "FSC-A", "y_channel": "SSC-A", "vertices": [[150, 80], [950, 80], [950, 900], [150, 900]]}}},
    {"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "open_in_app", "arguments": {"sample": 1, "population": [], "x_channel": "FSC-A", "y_channel": "SSC-A"}}},
    {"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": "screenshot", "arguments": {}}},
    {"jsonrpc": "2.0", "id": 6, "method": "tools/call", "params": {"name": "undo", "arguments": {"sample": 1}}},
]
mcp = subprocess.run([exe, "mcp"], input="".join(json.dumps(m) + "\n" for m in msgs), capture_output=True, text=True, env=env, timeout=120)
for line in mcp.stdout.splitlines():
    d = json.loads(line); r = d.get("result", {})
    if "content" in r:
        print(d["id"], "error" if r["isError"] else "ok", r["content"][0]["text"][:220].replace("\n", " | "))
        if len(r["content"]) > 1:
            open(out_png, "wb").write(base64.b64decode(r["content"][1]["data"]))
            print("   picture saved")
link_pid = json.load(open(link))["pid"] if os.path.exists(link) else None
print("still the same window:", link_pid == app.pid)
app.terminate()
app.wait(timeout=30)
print("window closed")
