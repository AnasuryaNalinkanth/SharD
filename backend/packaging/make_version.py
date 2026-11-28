"""Write a PyInstaller version-info file so Windows (Task Manager's Startup
apps, file Properties) shows "SharD" and its version instead of a bare exe."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from app import __version__  # noqa: E402

nums = tuple(int(x) for x in (__version__.split(".") + ["0"] * 4)[:4])
out = Path(sys.argv[1])
out.parent.mkdir(parents=True, exist_ok=True)
out.write_text(f"""VSVersionInfo(
  ffi=FixedFileInfo(filevers={nums}, prodvers={nums}, mask=0x3f, flags=0x0, OS=0x40004,
                    fileType=0x1, subtype=0x0, date=(0, 0)),
  kids=[
    StringFileInfo([StringTable('040904B0', [
      StringStruct('CompanyName', 'SharD'),
      StringStruct('FileDescription', 'SharD'),
      StringStruct('FileVersion', '{__version__}'),
      StringStruct('InternalName', 'SharD'),
      StringStruct('OriginalFilename', 'SharD.exe'),
      StringStruct('ProductName', 'SharD'),
      StringStruct('ProductVersion', '{__version__}')])]),
    VarFileInfo([VarStruct('Translation', [1033, 1200])])
  ]
)
""", encoding="utf-8")
print(out)
