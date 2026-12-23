import Flutter
import UIKit

class SceneDelegate: FlutterSceneDelegate {
  override func sceneDidBecomeActive(_ scene: UIScene) {
    TawamRuntime.shared.nudge()
    super.sceneDidBecomeActive(scene)
  }
}
