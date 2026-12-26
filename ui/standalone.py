"""Local workspace and read-only run viewer. Only the launching user selects filesystem paths."""
from pathlib import Path
import subprocess
import sys
import tempfile
import webbrowser

if sys.version_info < (3, 11):
    sys.exit("simon-says ui needs Python 3.11 or later on PATH.")

simon, mode, *runs = sys.argv[1:]
with tempfile.TemporaryDirectory() as tmp:
    package = Path(tmp) / "ui"
    subprocess.run([simon, "ui", "--export-v1", package], check=True)
    sys.path.insert(0, str(package))
    from viewer import Viewer
    from ui_server import Handler, WorkspaceHandler, WorkspacePanel, launches, local_server
    sys.path.pop(0)


paths = [Path(arg).resolve() for arg in runs] or [Path.cwd()]
root = paths[0]
if len(paths) == 1 and not (root / "state.json").is_file():
    try:
        config = launches.discover(root, simon)
    except (OSError, launches.Refused) as error:
        sys.exit(f"{error} Supply a workspace root or an existing run directory.")
    viewer = WorkspacePanel(config, root, root / "simon.toml")
    handler = WorkspaceHandler
else:
    viewer = Viewer(simon)
    handler = Handler
    for directory in paths:
        if not (directory / "state.json").is_file():
            sys.exit(f"No Simon state.json in {directory}")
        label = directory.parent.name if directory.name == "run" else directory.name
        viewer.observe(label, directory)

try:
    with local_server(viewer, handler) as server:
        url = server.expected_origin + "/#" + server.secret
        print(url, flush=True)
        if mode == "open":
            webbrowser.open(url)
        server.serve_forever()
except KeyboardInterrupt:
    pass
except OSError as error:
    sys.exit(f"Cannot serve Simon UI: {error}")
finally:
    viewer.shutdown()
