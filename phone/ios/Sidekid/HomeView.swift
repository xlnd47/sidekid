import SwiftUI

struct HomeView: View {
    @Environment(Sidekid.self) private var sidekid
    @State private var leaving = false
    private var child: String { sidekid.pairing?.child ?? "" }

    var body: some View {
        // Not a cover over the rest: as long as we do not know who you are, there is nothing underneath.
        if sidekid.allowed { home } else { lock }
    }

    private var home: some View {
        VStack(spacing: 16) {
            top
            if sidekid.asking { question.transition(.move(edge: .top).combined(with: .opacity)) }
            if !sidekid.check.isEmpty { check.transition(.move(edge: .top).combined(with: .opacity)) }
            time
            messages
            Spacer(minLength: 0)
            if !sidekid.note.isEmpty { Text(sidekid.note).font(.subheadline).foregroundStyle(Color.quiet).multilineTextAlignment(.center) }
            talk
        }
        .padding(20)
        .background(Color.night)
        .animation(.snappy, value: sidekid.asking)
        .animation(.snappy, value: sidekid.check)
        .animation(.snappy, value: sidekid.call)
        .confirmationDialog("Disconnect this phone from the PC?", isPresented: $leaving, titleVisibility: .visible) {
            Button("Disconnect", role: .destructive) { sidekid.unpair() }
        }
    }

    private var top: some View {
        HStack(alignment: .top) {
            VStack(alignment: .leading, spacing: 4) {
                Text(headline).font(.title2.bold()).foregroundStyle(Color.paper)
                if !sidekid.connected {
                    Text(sidekid.why).font(.subheadline).foregroundStyle(Color.quiet)
                } else if sidekid.far {
                    Label("From outside the house", systemImage: "globe.europe.africa.fill").font(.subheadline).foregroundStyle(Color.quiet)
                }
            }
            Spacer()
            Menu {
                Button("Disconnect this phone", systemImage: "iphone.slash", role: .destructive) { leaving = true }
            } label: {
                Image(systemName: "ellipsis").foregroundStyle(Color.quiet).frame(width: 44, height: 44)
            }
            .accessibilityLabel("More")
        }
    }

    private var lock: some View {
        VStack(spacing: 18) {
            Image(systemName: "lock.fill").font(.largeTitle).foregroundStyle(Color.lamp)
            Text("You are not at home").font(.title2.bold()).foregroundStyle(Color.paper)
            if sidekid.noLock {
                Text("First set a code on this iPhone, in Settings. Otherwise anyone who finds it can reach \(child)'s PC.").foregroundStyle(Color.quiet).multilineTextAlignment(.center)
            } else {
                Text("Show that it is you, then you can reach \(child)'s PC.").foregroundStyle(Color.quiet).multilineTextAlignment(.center)
            }
            Button("Unlock") { sidekid.unlock() }.buttonStyle(Big(back: .lamp, ink: .night))
            // Picked up while the phone was locked: hanging up always works.
            if sidekid.call != .off { talk.padding(.top, 20) }
        }
        .padding(28)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Color.night)
        .onAppear { sidekid.unlock() }
    }

    private var headline: LocalizedStringKey {
        guard let s = sidekid.status else { return sidekid.connected ? "\(child)'s PC is on" : "No connection with \(child)'s PC" }
        switch s.mode {
        case .paused: return "\(child) is paused"
        case .locked: return "\(child)'s PC is locked"
        case .time_up: return "Play time is up"
        case .playing:
            if let game = s.playing { return "\(child) is playing \(game)" }
            return "\(child)'s PC is on"
        }
    }

    private var question: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("\(child) asks for more time").font(.headline).foregroundStyle(Color.night)
            HStack(spacing: 10) {
                Button("Not now") { sidekid.answer(0) }.buttonStyle(Big(back: .night.opacity(0.12), ink: .night))
                Button("15 min") { sidekid.answer(15) }.buttonStyle(Big(back: .night, ink: .lamp))
                Button("30 min") { sidekid.answer(30) }.buttonStyle(Big(back: .night, ink: .lamp))
            }
        }
        .padding(18)
        .background(Color.lamp, in: .rect(cornerRadius: 22))
    }

    private var check: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text("Also outside the house?").font(.headline).foregroundStyle(Color.paper)
            Text(sidekid.check).font(.system(size: 44, weight: .bold, design: .rounded)).monospacedDigit().foregroundStyle(Color.lamp)
                .accessibilityLabel(sidekid.check.map(String.init).joined(separator: " "))
            Text("Is this code in Sidekid on your computer too? Then let this phone in there, and keep this open until you did.").font(.subheadline).foregroundStyle(Color.quiet)
        }
        .padding(18)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color.card, in: .rect(cornerRadius: 22))
    }

    private var time: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Text(sidekid.status.map { "\($0.leftMinutes)" } ?? "–")
                    .font(.system(size: 76, weight: .bold, design: .rounded)).monospacedDigit().foregroundStyle(Color.lamp)
                    .contentTransition(.numericText())
                Text("minutes left").foregroundStyle(Color.paper)
            }
            ProgressView(value: used).tint(.lamp)
            HStack(spacing: 10) {
                Button("− 15 min") { sidekid.addMinutes(-15) }.buttonStyle(Big(back: .button, ink: .paper))
                Button("+ 15 min") { sidekid.addMinutes(15) }.buttonStyle(Big(back: .button, ink: .paper))
            }
        }
        .padding(20)
        .background(Color.card, in: .rect(cornerRadius: 22))
        .disabled(!sidekid.connected)
    }

    private var used: Double {
        guard let s = sidekid.status, s.total_secs > 0 else { return 0 }
        return min(1, Double(s.played_secs) / Double(s.total_secs))
    }

    private var messages: some View {
        HStack(spacing: 10) {
            ForEach([String(localized: "10 more minutes"), String(localized: "Dinner time!")], id: \.self) { text in
                Button(text) { sidekid.say(text) }.buttonStyle(Big(back: .card, ink: .paper))
            }
        }
        .disabled(!sidekid.connected)
    }

    @ViewBuilder private var talk: some View {
        if !sidekid.callNote.isEmpty { Text(sidekid.callNote).font(.subheadline).foregroundStyle(Color.stop).multilineTextAlignment(.center) }
        switch sidekid.call {
        case .off:
            Button { sidekid.startCall() } label: { Label("Talk to \(child)", systemImage: "phone.fill").font(.title3.bold()).padding(.vertical, 10) }
                .buttonStyle(Big(back: .lamp, ink: .night))
                .disabled(!sidekid.connected)
        case .ringing:
            Label("\(child) is calling", systemImage: "phone.fill").font(.title3.bold()).foregroundStyle(Color.lamp).padding(.vertical, 18)
        case .connecting, .on:
            VStack(spacing: 18) {
                VStack(spacing: 4) {
                    Text(sidekid.call == .on ? "You are talking with \(child)" : "Connecting to \(child)").font(.headline).foregroundStyle(Color.paper)
                    HStack(spacing: 8) {
                        Circle().fill(sidekid.childSpeaks ? Color.lamp : Color.button).frame(width: 10, height: 10)
                        Text(Duration.seconds(sidekid.callSeconds), format: .time(pattern: .minuteSecond)).monospacedDigit().foregroundStyle(Color.quiet)
                    }
                    .opacity(sidekid.call == .on ? 1 : 0)
                }
                HStack(spacing: 28) {
                    round("Mute", icon: sidekid.muted ? "mic.slash.fill" : "mic.fill", lit: sidekid.muted) { sidekid.toggleMute() }
                    round("Hang up", icon: "phone.down.fill", lit: true, color: .stop) { sidekid.hangUp() }
                    round("Speaker", icon: "speaker.wave.2.fill", lit: sidekid.speaker) { sidekid.setSpeaker(!sidekid.speaker) }
                }
            }
            .padding(20)
            .frame(maxWidth: .infinity)
            .background(Color.card, in: .rect(cornerRadius: 22))
        }
    }

    private func round(_ name: LocalizedStringKey, icon: String, lit: Bool, color: Color = .lamp, do action: @escaping () -> Void) -> some View {
        VStack(spacing: 8) {
            Button(action: action) {
                Image(systemName: icon).font(.title2).frame(width: 68, height: 68)
                    .foregroundStyle(lit ? Color.night : Color.paper).background(lit ? color : Color.button, in: .circle)
            }
            .accessibilityLabel(name)
            Text(name).font(.caption).foregroundStyle(Color.quiet).accessibilityHidden(true)
        }
    }
}
