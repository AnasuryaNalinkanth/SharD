// Use a running app's window by the names of its controls, through macOS's
// accessibility interface (System Events mixes up SharD's two processes, which
// share a name).
//   ui <pid> press|pick|focus|sees <name or text>     exit code 0 when it is there
//   (pick: one of a group of choices, by how its name starts)
//   ui <pid> list
import ApplicationServices

let args = CommandLine.arguments
let app = AXUIElementCreateApplication(pid_t(args[1])!)
let what = args[2]
let wanted = args.count > 3 ? args[3] : ""

func get(_ e: AXUIElement, _ name: String) -> CFTypeRef? {
  var v: CFTypeRef?
  return AXUIElementCopyAttributeValue(e, name as CFString, &v) == .success ? v : nil
}
func text(_ e: AXUIElement, _ name: String) -> String { get(e, name) as? String ?? "" }

func visit(_ e: AXUIElement, _ depth: Int = 0) -> Bool {
  let role = text(e, kAXRoleAttribute)
  let names = [text(e, kAXTitleAttribute), text(e, kAXDescriptionAttribute)]
  switch what {
  // a button that opens a menu has a role of its own, and can carry its name as its value
  case "press" where ["AXButton", "AXLink", "AXMenuItem", "AXPopUpButton", "AXMenuButton"].contains(role)
    && (names + [text(e, kAXValueAttribute)]).contains(wanted):
    return AXUIElementPerformAction(e, kAXPressAction as CFString) == .success
  case "pick" where role == "AXRadioButton" && names.contains(where: { $0.hasPrefix(wanted) }):
    return AXUIElementPerformAction(e, kAXPressAction as CFString) == .success
  case "focus" where role == "AXTextField" && names.contains(wanted):
    return AXUIElementSetAttributeValue(e, kAXFocusedAttribute as CFString, kCFBooleanTrue) == .success
  case "sees" where role == "AXStaticText" && text(e, kAXValueAttribute).contains(wanted):
    return true
  case "list":
    print(String(repeating: " ", count: depth) + role, names, text(e, kAXValueAttribute))
  default: break
  }
  for child in get(e, kAXChildrenAttribute) as? [AXUIElement] ?? [] where visit(child, depth + 1) { return true }
  return false
}

let windows = get(app, kAXWindowsAttribute) as? [AXUIElement] ?? []
if what == "list" { print("trusted:", AXIsProcessTrusted(), "windows:", windows.count) }
exit(windows.contains { visit($0) } ? 0 : 1)
