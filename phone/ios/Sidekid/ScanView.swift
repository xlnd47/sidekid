import AVFoundation
import SwiftUI

/// The camera, until it sees a QR code.
struct ScanView: View {
    var found: (String) -> Void
    @State private var allowed: Bool?

    var body: some View {
        ZStack(alignment: .bottom) {
            Color.black.ignoresSafeArea()
            if allowed == true { Camera(found: found).ignoresSafeArea() }
            Text(allowed == false
                ? "Your iPhone blocks the camera. Turn it on for Sidekid in Settings, or type the code."
                : "Point the camera at the square on your computer.")
                .multilineTextAlignment(.center)
                .foregroundStyle(Color.paper)
                .padding(16)
                .background(Color.night.opacity(0.85), in: .rect(cornerRadius: 14))
                .padding(24)
        }
        .task { allowed = await AVCaptureDevice.requestAccess(for: .video) }
    }
}

private struct Camera: UIViewControllerRepresentable {
    var found: (String) -> Void
    func makeUIViewController(context _: Context) -> CameraController { CameraController(found) }
    func updateUIViewController(_: CameraController, context _: Context) {}
}

private final class CameraController: UIViewController, AVCaptureMetadataOutputObjectsDelegate {
    private let session = AVCaptureSession()
    private let line = DispatchQueue(label: "camera")
    private var preview: AVCaptureVideoPreviewLayer?
    private var found: ((String) -> Void)?

    init(_ found: @escaping (String) -> Void) {
        self.found = found
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable) required init?(coder _: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        guard let camera = AVCaptureDevice.default(for: .video), let input = try? AVCaptureDeviceInput(device: camera) else { return }
        let output = AVCaptureMetadataOutput()
        session.addInput(input)
        session.addOutput(output)
        output.setMetadataObjectsDelegate(self, queue: .main)
        output.metadataObjectTypes = [.qr]
        let preview = AVCaptureVideoPreviewLayer(session: session)
        preview.videoGravity = .resizeAspectFill
        view.layer.addSublayer(preview)
        self.preview = preview
        line.async { [session] in session.startRunning() }
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        preview?.frame = view.bounds
    }

    override func viewDidDisappear(_ animated: Bool) {
        super.viewDidDisappear(animated)
        line.async { [session] in session.stopRunning() }
    }

    func metadataOutput(_: AVCaptureMetadataOutput, didOutput objects: [AVMetadataObject], from _: AVCaptureConnection) {
        guard let text = objects.lazy.compactMap({ ($0 as? AVMetadataMachineReadableCodeObject)?.stringValue }).first else { return }
        // Only the first one counts.
        found?(text)
        found = nil
    }
}
