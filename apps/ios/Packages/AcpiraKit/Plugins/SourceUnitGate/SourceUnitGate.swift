import Foundation
import PackagePlugin

@main
struct SourceUnitGate: BuildToolPlugin {
  func createBuildCommands(context: PluginContext, target: Target) async throws -> [Command] {
    // Partition apps/ios across the three root targets so a full build scans each file once instead of three times,
    // while standalone builds of any root target still check its own sources.
    let pkg = context.package.directoryURL
    let ios = pkg.deletingLastPathComponent().deletingLastPathComponent()
    let output = context.pluginWorkDirectoryURL.appending(path: "source-units")
    try FileManager.default.createDirectory(at: output, withIntermediateDirectories: true)
    let paths: [String]
    switch target.name {
    case "AcpiraModels", "AcpiraMarkdown":
      paths = [target.directoryURL.path]
    default:
      // AcpiraDesign sits below AcpiraLive, AcpiraWidgets, AcpiraUI and Acpira, so it covers the rest of apps/ios.
      let candidates = [
        ios.appending(path: "Acpira"),
        ios.appending(path: "AcpiraTests"),
        ios.appending(path: "AcpiraWidgets"),
        pkg.appending(path: "Plugins"),
        pkg.appending(path: "Tests"),
        pkg.appending(path: "Sources/AcpiraDesign"),
        pkg.appending(path: "Sources/AcpiraFixtures"),
        pkg.appending(path: "Sources/AcpiraLive"),
        pkg.appending(path: "Sources/AcpiraRemote"),
        pkg.appending(path: "Sources/AcpiraSync"),
        pkg.appending(path: "Sources/AcpiraUI"),
      ]
      paths = candidates.filter { FileManager.default.fileExists(atPath: $0.path) }.map(\.path)
    }
    return [
      .prebuildCommand(
        displayName: "Check Swift source units (\(target.name))",
        executable: URL(fileURLWithPath: "/bin/sh"),
        arguments: [ios.appending(path: "scripts/check-source-units.sh").path] + paths,
        environment: ["HOME": NSHomeDirectory(), "PATH": ProcessInfo.processInfo.environment["PATH"] ?? "/usr/bin:/bin"],
        outputFilesDirectory: output
      ),
    ]
  }
}
