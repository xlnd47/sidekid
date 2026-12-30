import AVFAudio
import CallKit
import PushKit
import UIKit

/// Makes this phone ring like for any other call, also when it is locked or Sidekid is closed. Apple only wakes us up: who
/// is calling is in our own keychain, and whether it is true we ask the PC.
@MainActor
final class Bell: NSObject {
    enum Ended { case answeredElsewhere, unanswered, failed, over }

    /// The user picked up; then the sound may start, and that comes apart.
    var onAnswer: () -> Void = {}
    var onSound: () -> Void = {}
    /// Refused or hung up, by the user.
    var onHangUp: () -> Void = {}
    var onMute: (Bool) -> Void = { _ in }
    /// Apple woke us up. Always has to ring something.
    var onWake: () -> Void = {}
    /// How Apple can reach this phone; `nil` when it no longer can.
    var onToken: (Data?) -> Void = { _ in }

    /// The call that iOS knows, from the first ring until hanging up.
    private(set) var ringing: UUID?
    private let provider: CXProvider
    private let calls = CXCallController()
    private var registry: PKPushRegistry?

    override init() {
        let about = CXProviderConfiguration()
        about.supportsVideo = false
        about.maximumCallGroups = 1
        about.maximumCallsPerCallGroup = 1
        about.supportedHandleTypes = [.generic]
        about.iconTemplateImageData = UIImage(named: "CallIcon")?.pngData()
        provider = CXProvider(configuration: about)
        super.init()
        provider.setDelegate(self, queue: .main)
    }

    /// Without a link there is nobody who could call.
    func listen(_ on: Bool) {
        if registry == nil {
            registry = PKPushRegistry(queue: .main)
            registry?.delegate = self
        }
        registry?.desiredPushTypes = on ? [.voIP] : []
    }

    var token: Data? { registry?.pushToken(for: .voIP) }

    /// Rings. `done` hears whether iOS lets us: with Do Not Disturb it does not.
    func ring(_ name: String, done: @escaping (Bool) -> Void) {
        let id = UUID()
        ringing = id
        provider.reportNewIncomingCall(with: id, update: Self.about(name)) { error in
            DispatchQueue.main.async {
                if error != nil, self.ringing == id { self.ringing = nil }
                done(error == nil)
            }
        }
    }

    #if DEBUG
    /// A simulator shows no screen for a call.
    func pickUp() { ask { CXAnswerCallAction(call: $0) } otherwise: {} }
    #endif

    /// Every time Apple wakes us up, iOS wants to hear of a call. When there is nothing to ring for, it is over at once.
    func mention(_ name: String) {
        // The one that it knows already changes nothing.
        let id = ringing ?? UUID()
        provider.reportNewIncomingCall(with: id, update: Self.about(name)) { error in
            DispatchQueue.main.async {
                if error == nil, self.ringing != id { self.provider.reportCall(with: id, endedAt: nil, reason: .unanswered) }
            }
        }
    }

    private static func about(_ name: String) -> CXCallUpdate {
        let who = CXCallUpdate()
        who.remoteHandle = CXHandle(type: .generic, value: name)
        who.localizedCallerName = name
        (who.hasVideo, who.supportsHolding, who.supportsGrouping, who.supportsUngrouping, who.supportsDTMF) = (false, false, false, false, false)
        return who
    }

    /// Something else ended it: tells iOS.
    func ended(_ why: Ended) {
        guard let id = ringing else { return }
        ringing = nil
        let reason: CXCallEndedReason = switch why {
        case .answeredElsewhere: .answeredElsewhere
        case .unanswered: .unanswered
        case .failed: .failed
        case .over: .remoteEnded
        }
        provider.reportCall(with: id, endedAt: nil, reason: reason)
    }

    /// The user hangs up or mutes in our own app: iOS has to know, and then tells us in the ordinary way.
    func hangUp() { ask { CXEndCallAction(call: $0) } otherwise: { self.onHangUp() } }
    func mute(_ on: Bool) { ask { CXSetMutedCallAction(call: $0, muted: on) } otherwise: { self.onMute(on) } }

    private func ask(_ action: (UUID) -> CXCallAction, otherwise: @escaping () -> Void) {
        guard let id = ringing else { return otherwise() }
        calls.request(CXTransaction(action: action(id))) { error in
            if error != nil { DispatchQueue.main.async(execute: otherwise) }
        }
    }

    /// An app from Xcode has another place at Apple than one from the App Store, that does not have this file.
    static let sandbox: Bool = {
        guard let file = Bundle.main.url(forResource: "embedded", withExtension: "mobileprovision"),
              let text = try? String(contentsOf: file, encoding: .isoLatin1),
              let at = text.range(of: "<key>aps-environment</key>") else { return false }
        return text[at.upperBound...].prefix(60).contains("development")
    }()
}

// The registry and the provider were both told to use the main queue.
extension Bell: @preconcurrency PKPushRegistryDelegate {
    func pushRegistry(_ registry: PKPushRegistry, didUpdate credentials: PKPushCredentials, for type: PKPushType) {
        onToken(credentials.token)
    }

    func pushRegistry(_ registry: PKPushRegistry, didInvalidatePushTokenFor type: PKPushType) { onToken(nil) }

    func pushRegistry(_ registry: PKPushRegistry, didReceiveIncomingPushWith payload: PKPushPayload, for type: PKPushType, completion: @escaping () -> Void) {
        // iOS ends an app that wakes up and does not ring, so nothing comes before this.
        onWake()
        completion()
    }
}

extension Bell: @preconcurrency CXProviderDelegate {
    func providerDidReset(_ provider: CXProvider) {
        ringing = nil
        onHangUp()
    }

    func provider(_ provider: CXProvider, perform action: CXAnswerCallAction) {
        guard action.callUUID == ringing else { return action.fail() }
        onAnswer()
        action.fulfill()
    }

    func provider(_ provider: CXProvider, perform action: CXEndCallAction) {
        if action.callUUID == ringing {
            ringing = nil
            onHangUp()
        }
        action.fulfill()
    }

    func provider(_ provider: CXProvider, perform action: CXSetMutedCallAction) {
        onMute(action.isMuted)
        action.fulfill()
    }

    func provider(_ provider: CXProvider, didActivate session: AVAudioSession) { onSound() }
}
