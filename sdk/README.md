# SDKs

Clients for smortbox in Python and TypeScript, and an MCP server for AI agents. They have no runtime dependencies.

They aren't on PyPI or npm yet, so install them from a copy of this repository. Set `SMORTBOX_API_KEY`, and
`SMORTBOX_URL` if the server isn't on this machine.

## Python

Needs Python 3.10 or newer. From the top folder of this repository:

```sh
python3 -m venv venv
. venv/bin/activate
pip install ./sdk/python
```

```python
from smortbox import Smortbox

with Smortbox().create(name="demo") as sandbox:  # deleted at the end
    sandbox.write("/work/main.py", "print(6 * 7)")
    print(sandbox.run("python3 main.py").stdout)

    server = sandbox.start("python3 -m http.server 8000")
    print(sandbox.share(8000))
```

## TypeScript

Needs Node.js 20 or newer. From the top folder of this repository, build it once:

```sh
(cd sdk/typescript && npm ci)
```

Then add it to your own project with `npm install /path/to/smortbox/sdk/typescript`.

```ts
import { Smortbox } from "smortbox";

const sandbox = await new Smortbox().create({ name: "demo", timeout_minutes: 10 });
console.log((await sandbox.run("node -p '6 * 7'")).stdout);
const [copy] = await sandbox.fork();
await sandbox.delete();
```

## AI agents (MCP)

The Python package includes `smortbox-mcp`. It lets an agent create sandboxes, run commands, edit files, start
servers and share them. Add it to your agent's settings:

```json
{
  "mcpServers": {
    "smortbox": {
      "command": "/path/to/venv/bin/smortbox-mcp",
      "env": { "SMORTBOX_URL": "http://127.0.0.1:8080", "SMORTBOX_API_KEY": "..." }
    }
  }
}
```

**The agent gets your admin key's access**, so it can use and delete every sandbox on that server.

## Test

`sdk/test.sh path/to/smortbox` starts a server with the fake backend and tests both clients and the MCP server.

`sdk/real.sh` uses them with real sandboxes on a running server.
