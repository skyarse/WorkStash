import configparser
import gzip
import sys
import xml.etree.ElementTree as ET
from pathlib import Path

import gi

gi.require_version("Flatpak", "1.0")
from gi.repository import Flatpak, Gio

bundle, desktop_path = sys.argv[1:]
ref = Flatpak.BundleRef.new(Gio.File.new_for_path(bundle))
metadata = ref.get_appstream()
assert metadata is not None, "The Flatpak bundle has no embedded AppStream catalogue"
component = ET.fromstring(gzip.decompress(metadata.get_data())).find("component")
assert component is not None
assert component.findtext("id") == ref.get_name() == "io.github.skyarse.WorkStash"
assert component.findtext("name") == "WorkStash"
assert component.findtext("developer/name") == "skyarse"
assert (component.findtext("summary") or "").strip()
assert (component.findtext("summary[@{http://www.w3.org/XML/1998/namespace}lang='ru']") or "").strip()
assert (component.findtext("description/p") or "").strip()
desktop_id = component.findtext("launchable[@type='desktop-id']")
assert desktop_id == Path(desktop_path).name
for size in (64, 128):
    assert ref.get_icon(size) is not None, f"Missing bundled {size}x{size} icon"

desktop = configparser.ConfigParser(interpolation=None)
assert desktop.read(desktop_path)
assert desktop["Desktop Entry"]["Name"] == component.findtext("name")
command = desktop["Desktop Entry"]["Exec"]
assert "flatpak run " in command and "--command=workstash" in command
assert ref.get_name() in command and f"--branch={ref.get_branch()}" in command
