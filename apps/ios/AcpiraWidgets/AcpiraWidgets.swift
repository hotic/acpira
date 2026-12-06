import AcpiraLive
import SwiftUI
import WidgetKit

// The widget extension stays as thin as the app target: the running turn's Live Activity lives in AcpiraKit's
// AcpiraLive, which the app starts and updates (AcpiraUI `LiveCenter`)
@main
struct AcpiraWidgets: WidgetBundle {
  var body: some Widget {
    LiveWidget()
  }
}
