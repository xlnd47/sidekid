import AVFoundation
import LocalAuthentication
import Observation
import UIKit

/// Everything the screens show, and everything you can do.
@MainActor @Observable
final class Sidekid {
    struct Status: Decodable, Equatable {
        enum Mode: String, Decodable { case playing, paused, locked, time_up }
        var mode: Mode
        var playing: String?
        var left_secs: Int
        var played_secs: Int
        var total_secs: Int
        var leftMinutes: Int { (left_secs + 59) / 60 }
    }

    /// `ringing`: the child calls, and nobody has picked up yet.
    enum Call { case off, ringing, connecting, on }

    private(set) var pairing: Pairing?
    private(set) var connected = false
    /// From outside the house.
    private(set) var far = false
    /// Outside the house the phone first asks who you are.
    private(set) var unlocked = false
    /// This phone has no code, so it cannot ask who you are.
    private(set) var noLock = false
    var allowed: Bool { !far || unlocked }
    /// Why there is no connection.
    private(set) var why = ""
    private(set) var status: Status?
    private(set) var asking = false
    private(set) var call = Call.off
    private(set) var callNote = ""
    private(set) var callSeconds = 0
    private(set) var childSpeaks = false
    private(set) var muted = false
    private(set) var speaker = false
    private(set) var note = ""
    /// Has to be on the computer of the parent too, before this phone may come in from outside.
    private(set) var check = ""

    @ObservationIgnored private var phone: OpaquePointer?
    @ObservationIgnored private var ear: Unmanaged<Ear>?
    @ObservationIgnored private let finder = Finder()
    @ObservationIgnored private var clock: Timer?
    @ObservationIgnored private var watching: [NSObjectProtocol] = []
    @ObservationIgnored private let bell = Bell()
    /// This call came in: iOS keeps the sound, and whoever picked up did not have to show who they are.
    @ObservationIgnored private var cameIn = false
    @ObservationIgnored private var soundReady = false
    /// The PC says that the child is really calling. Until then no microphone opens, not here and not there: anyone who can
    /// send something through Apple can make a phone ring.
    @ObservationIgnored private var believed = false
    /// From here on the PC opens its microphone, if it has not already.
    @ObservationIgnored private var askedPC = false
    /// iOS is asking whether we may use the microphone.
    @ObservationIgnored private var askingYou = false
    /// What the PC said last about that; `nil` without a line.
    @ObservationIgnored private var pcRings: Bool?
    @ObservationIgnored private var refused = Date.distantPast
    /// Tapped in the list of calls: call as soon as we may, but not hours later.
    @ObservationIgnored private var callBackUntil = Date.distantPast
    /// How long a phone that was woken up waits for the PC to say that it is true.
    private static let believe: TimeInterval = 45

    init() {
        bell.onToken = { [weak self] in self?.tellBell($0) }
        bell.onWake = { [weak self] in self?.wake() }
        bell.onAnswer = { [weak self] in self?.pickUp() }
        bell.onSound = { [weak self] in
            self?.soundReady = true
            self?.openIfReady()
        }
        bell.onHangUp = { [weak self] in
            if self?.call == .ringing { self?.refused = .now }
            self?.endCall(note: "")
        }
        bell.onMute = { [weak self] in self?.setMute($0) }
        load()
    }

    /// Only when we know for sure that there is no link, nobody can call.
    private func load() {
        let (found, closed) = Pairing.load()
        pairing = found
        bell.listen(found != nil || closed)
    }

    /// Gets the messages, on whatever thread they come.
    private final class Ear {
        weak var owner: Sidekid?
        init(_ owner: Sidekid) { self.owner = owner }
    }

    // MARK: The line

    func connect() {
        if pairing == nil { load() }
        guard phone == nil, let pairing else { return }
        let ear = Unmanaged.passRetained(Ear(self))
        self.ear = ear
        let language = Bundle.main.preferredLocalizations.first ?? "en"
        phone = sidekid_start(pairing.code, pairing.child, language, pairing.road, UIDevice.current.name, ear.toOpaque()) { owner, json in
            guard let owner, let json else { return }
            let ear = Unmanaged<Ear>.fromOpaque(owner).takeUnretainedValue()
            let data = Data(bytes: json, count: strlen(json))
            DispatchQueue.main.async { [weak ear] in ear?.owner?.hear(data) }
        }
        if let token = bell.token { tellBell(token) }
        #if DEBUG
        // To try from outside the house while you are at home: `-outside YES`.
        if UserDefaults.standard.bool(forKey: "outside") { return }
        #endif
        if let address = pairing.address { sidekid_try_address(phone, address) }
        finder.onAddress = { [weak self] address in
            guard let phone = self?.phone else { return }
            sidekid_try_address(phone, address)
        }
        finder.start()
    }

    func rest() {
        guard call == .off else { return }
        disconnect()
        (unlocked, far) = (false, false)
    }

    func unlock() {
        #if DEBUG
        if UserDefaults.standard.bool(forKey: "trusted") { return unlocked = true }
        #endif
        let who = LAContext()
        // Face ID, or the code of the phone.
        noLock = !who.canEvaluatePolicy(.deviceOwnerAuthentication, error: nil)
        guard !noLock else { return }
        who.evaluatePolicy(.deviceOwnerAuthentication, localizedReason: String(localized: "To reach the PC from outside the house.")) { ok, _ in
            DispatchQueue.main.async {
                self.unlocked = ok
                self.callBackIfReady()
            }
        }
    }

    /// Kept in the keychain with the rest of the link.
    private func keep(_ road: String?) {
        guard var new = pairing, new.road != road else { return }
        new.road = road
        if new.save() { pairing = new }
    }

    private func disconnect() {
        finder.stop()
        endCall(note: "")
        if let phone { sidekid_stop(phone) }
        phone = nil
        // After stopping, nothing is told any more.
        ear?.release()
        ear = nil
        (connected, status, asking, check, pcRings) = (false, nil, false, "", nil)
    }

    func pair(_ new: Pairing) {
        disconnect()
        let kept = new.save()
        pairing = new
        bell.listen(true)
        connect()
        if !kept { show(String(localized: "The code could not be kept on this phone. Next time you have to scan it again.")) }
    }

    func unpair() {
        // Then Apple forgets it too, and the PC hears that the next time.
        bell.listen(false)
        disconnect()
        Pairing.forget()
        pairing = nil
        why = ""
    }

    private struct News: Decodable {
        var kind: String
        var why, pc, text, note, road, code: String?
        var on, far: Bool?
    }

    private func hear(_ data: Data) {
        guard let news = try? JSONDecoder().decode(News.self, from: data) else { return }
        switch news.kind {
        case "searching": 
            (connected, status, asking, check, why) = (false, nil, false, "", news.why ?? "")
            // The next line has to say it again.
            (pcRings, believed) = (nil, false)
        case "connected":
            // Whoever is in the middle of a call and walks out of the door has already shown who they are. Whoever only picked
            // up has not: that also works while the phone is locked.
            if call != .off, !cameIn, allowed { unlocked = true }
            (connected, far) = (true, news.far == true)
            openIfReady()
            callBackIfReady()
        case "ringing": pcSays(news.on == true)
        case "keep": keep(news.road)
        case "drop": keep(nil)
        case "check": check = news.code ?? ""
        case "status": status = try? JSONDecoder().decode(Status.self, from: data)
        case "asking":
            asking = news.on == true
            if asking { UINotificationFeedbackGenerator().notificationOccurred(.warning) }
        case "note": show(news.text ?? "")
        case "call" where news.on == true: callStarted(note: news.note ?? "")
        case "call": endCall(note: news.note ?? "")
        default: break
        }
    }

    private func show(_ text: String) {
        note = text
        DispatchQueue.main.asyncAfter(deadline: .now() + 5) { [weak self] in
            if self?.note == text { self?.note = "" }
        }
    }

    // MARK: Time and messages

    func addMinutes(_ minutes: Int) { if let phone, allowed { sidekid_add_minutes(phone, Int32(minutes)) } }

    func answer(_ minutes: Int) {
        guard allowed else { return }
        asking = false
        if let phone { sidekid_answer(phone, UInt16(minutes)) }
    }

    func say(_ text: String) { if let phone, allowed { sidekid_say(phone, text) } }

    // MARK: The child calls

    private func tellBell(_ token: Data?) {
        guard let phone else { return }
        guard let token else { return sidekid_bell(phone, nil, 0, false) }
        token.withUnsafeBytes { sidekid_bell(phone, $0.bindMemory(to: UInt8.self).baseAddress, UInt(token.count), Bell.sandbox) }
    }

    private var justRefused: Bool { refused.timeIntervalSinceNow > -15 }

    /// Apple woke us up. Something has to ring now, whatever is going on here.
    private func wake() {
        if pairing == nil { load() }
        // In the background there is no line without a call. If there still is one, it is from before iOS put us to sleep, and
        // what the PC said over it is old.
        if call == .off, UIApplication.shared.applicationState == .background { disconnect() }
        // It can come late: when the PC already said that it is over, or right after you refused.
        guard call == .off, pairing != nil, pcRings != false, phone == nil || !justRefused else {
            // Ringing already, talking, over, or no link.
            return bell.mention(pairing?.child ?? "Sidekid")
        }
        ring()
        connect()
    }

    private func ring() {
        guard call == .off, let pairing else { return }
        (call, callNote, muted, callSeconds, childSpeaks) = (.ringing, "", false, 0, false)
        (cameIn, soundReady, believed, askedPC, callBackUntil) = (true, false, false, false, .distantPast)
        bell.ring(pairing.child) { [weak self] rings in
            if !rings { self?.endCall(note: "") }
        }
        #if DEBUG
        // To try without a screen for calls: `-pickup YES`. A simulator hangs up by itself after a second.
        if UserDefaults.standard.bool(forKey: "pickup") {
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.3) { self.bell.pickUp() }
        }
        #endif
        let mine = bell.ringing
        DispatchQueue.main.asyncAfter(deadline: .now() + Self.believe) { [weak self] in
            guard let self, call == .ringing, bell.ringing == mine else { return }
            stopRinging()
        }
    }

    /// The line with the PC is closed for everyone else, so this is true.
    private func pcSays(_ rings: Bool) {
        pcRings = rings
        if rings {
            if !justRefused { ring() }
            guard cameIn, call == .ringing || call == .connecting else { return }
            believed = true
            openIfReady()
        } else if call == .connecting, cameIn, !askedPC, let child = pairing?.child {
            // Picked up, but someone else was first, or it was never true.
            endCall(note: String(localized: "\(child) is no longer calling."))
        } else {
            stopRinging()
        }
    }

    /// Someone else picked up, or the child is not calling any more.
    private func stopRinging() {
        guard call == .ringing else { return }
        bell.ended(.unanswered)
        endCall(note: "")
    }

    private func pickUp() {
        guard call == .ringing else { return }
        call = .connecting
        do {
            // iOS turns it on itself, and says when.
            try AVAudioSession.sharedInstance().setCategory(.playAndRecord, mode: .default, options: [.allowBluetoothHFP])
        } catch {
            return endCall(note: String(localized: "The sound on your phone does not start."))
        }
        // If there is still no line by then, there will not be one.
        let mine = bell.ringing
        DispatchQueue.main.asyncAfter(deadline: .now() + 20) { [weak self] in
            guard let self, call == .connecting, bell.ringing == mine, mine != nil else { return }
            endCall(note: String(localized: "No connection with the PC."))
        }
        openIfReady()
    }

    /// Picked up, the sound is ours, and the PC says that it is true: only now does it open its microphone.
    private func openIfReady() {
        guard call == .connecting, cameIn, soundReady, connected, believed, !askedPC, !askingYou else { return }
        askingYou = true
        AVAudioApplication.requestRecordPermission { allowed in
            DispatchQueue.main.async {
                self.askingYou = false
                // That can take a while the first time. If the line dropped meanwhile, the next one starts here again.
                guard self.call == .connecting, self.cameIn, self.connected, self.believed, let phone = self.phone else { return }
                guard allowed else {
                    return self.endCall(note: String(localized: "Your iPhone blocks the microphone. Turn it on for Sidekid in Settings."))
                }
                self.watchSound()
                self.soundMoved()
                self.askedPC = true
                sidekid_call(phone, true)
            }
        }
    }

    /// Tapped on a missed call.
    func callBack() {
        guard call == .off else { return }
        callBackUntil = .now + 30
        callBackIfReady()
    }

    private func callBackIfReady() {
        guard callBackUntil > .now, call == .off, connected, allowed else { return }
        startCall()
    }

    // MARK: The call

    func startCall() {
        guard call == .off, connected, allowed else { return }
        (call, callNote, muted, callSeconds, childSpeaks, cameIn) = (.connecting, "", false, 0, false, false)
        callBackUntil = .distantPast
        AVAudioApplication.requestRecordPermission { allowed in
            DispatchQueue.main.async { self.openLine(allowed) }
        }
    }

    private func openLine(_ allowed: Bool) {
        guard call == .connecting, !cameIn, let phone else { return }
        guard allowed else {
            return endCall(note: String(localized: "Your iPhone blocks the microphone. Turn it on for Sidekid in Settings."))
        }
        do {
            let session = AVAudioSession.sharedInstance()
            // Not the mode for calls: that one plays everything much softer, through the speaker too.
            try session.setCategory(.playAndRecord, mode: .default, options: [.allowBluetoothHFP])
            try session.setActive(true)
        } catch {
            return endCall(note: String(localized: "The sound on your phone does not start."))
        }
        watchSound()
        setSpeaker(false)
        sidekid_call(phone, true)
    }

    private func callStarted(note: String) {
        guard call != .off else { return }
        callNote = note
        guard call == .connecting else { return }
        call = .on
        clock = Timer.scheduledTimer(withTimeInterval: 0.25, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.look() }
        }
    }

    private func look() {
        guard let phone else { return }
        let now = sidekid_now(phone)
        guard now.on else { return }
        (callSeconds, childSpeaks) = (Int(now.secs), now.child_speaks)
        if now.mic_blocked, callNote.isEmpty {
            callNote = String(localized: "Your iPhone blocks the microphone. Turn it on for Sidekid in Settings.")
        }
    }

    func hangUp() { bell.hangUp() }

    private func endCall(note: String) {
        clock?.invalidate()
        clock = nil
        guard call != .off else { return }
        let rang = call == .ringing
        call = .off
        callNote = note
        // If iOS does not know yet.
        bell.ended(note.isEmpty ? .over : .failed)
        if !rang, let phone { sidekid_call(phone, false) }
        watching.forEach(NotificationCenter.default.removeObserver)
        watching = []
        UIDevice.current.isProximityMonitoringEnabled = false
        // The chime that says it is over still has to be heard.
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.8) { [weak self] in
            guard let self, call == .off else { return }
            if !cameIn { try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation) }
            if UIApplication.shared.applicationState == .background { rest() }
        }
    }

    func toggleMute() { bell.mute(!muted) }

    private func setMute(_ on: Bool) {
        muted = on
        if let phone { sidekid_mute(phone, on) }
    }

    func setSpeaker(_ on: Bool) {
        try? AVAudioSession.sharedInstance().overrideOutputAudioPort(on ? .speaker : .none)
        soundMoved()
    }

    private func soundMoved() {
        let outputs = AVAudioSession.sharedInstance().currentRoute.outputs.map(\.portType)
        speaker = outputs.contains(.builtInSpeaker)
        UIDevice.current.isProximityMonitoringEnabled = outputs.contains(.builtInReceiver)
    }

    private func watchSound() {
        let center = NotificationCenter.default
        watching = [
            center.addObserver(forName: AVAudioSession.routeChangeNotification, object: nil, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { self?.soundMoved() }
            },
            // An ordinary phone call comes first.
            center.addObserver(forName: AVAudioSession.interruptionNotification, object: nil, queue: .main) { [weak self] n in
                let kind = n.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt
                MainActor.assumeIsolated {
                    // For a call that came in, iOS does this itself.
                    if kind == AVAudioSession.InterruptionType.began.rawValue, self?.cameIn == false { self?.hangUp() }
                }
            },
        ]
    }
}
