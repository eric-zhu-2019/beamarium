import Foundation
import CoreGraphics
let args = CommandLine.arguments
let pid = Int32(args[1])!
let out = args[2]
let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as! [[String: Any]]
var best: (Int, Double)? = nil
var rect = ""
for w in list {
  guard let p = w[kCGWindowOwnerPID as String] as? Int32, p == pid else { continue }
  guard let layer = w[kCGWindowLayer as String] as? Int, layer == 0 else { continue }
  let b = w[kCGWindowBounds as String] as! [String: Double]
  let area = b["Width"]! * b["Height"]!
  let id = w[kCGWindowNumber as String] as! Int
  if best == nil || area > best!.1 { best = (id, area); rect = "\(Int(b["X"]!)),\(Int(b["Y"]!)),\(Int(b["Width"]!)),\(Int(b["Height"]!))" }
}
guard let (id, _) = best else { FileHandle.standardError.write("no window for pid\n".data(using: .utf8)!); exit(2) }
let t = Process()
t.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
let useRect = ProcessInfo.processInfo.environment["SHOT_MODE"] == "r"
t.arguments = useRect ? ["-x", "-R", rect, out] : ["-x", "-l", String(id), out]
try! t.run(); t.waitUntilExit()
print("shot window \(id) rect \(rect) -> \(out) status \(t.terminationStatus)")
exit(t.terminationStatus)
