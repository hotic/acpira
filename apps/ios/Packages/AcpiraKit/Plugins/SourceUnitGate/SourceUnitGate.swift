import Foundation
import PackagePlugin

@main
struct SourceUnitGate: BuildToolPlugin {
  func createBuildCommands(context: PluginContext, target: Target) async throws -> [Command] {
    // Xcode runs this during build planning. Check the app, widgets and hosted tests as well as the package.
    let ios = context.package.directoryURL.deletingLastPathComponent().deletingLastPathComponent()
    let output = context.pluginWorkDirectoryURL.appending(path: "source-units")
    try FileManager.default.createDirectory(at: output, withIntermediateDirectories: true)
    return [
      .prebuildCommand(
        displayName: "Check Swift source units",
        executable: URL(fileURLWithPath: "/bin/sh"),
        arguments: [ios.appending(path: "scripts/check-source-units.sh").path, ios.path],
        environment: ["HOME": NSHomeDirectory(), "PATH": ProcessInfo.processInfo.environment["PATH"] ?? "/usr/bin:/bin"],
        outputFilesDirectory: output
      ),
    ]
  }
}
