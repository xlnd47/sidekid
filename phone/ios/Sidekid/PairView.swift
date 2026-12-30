import SwiftUI

struct PairView: View {
    @Environment(Sidekid.self) private var sidekid
    @State private var scanning = false
    @State private var typing = false
    @State private var code = ""
    @State private var child = ""
    @State private var wrong = ""

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 28) {
                VStack(alignment: .leading, spacing: 10) {
                    Text("Talk with your child while they play").font(.largeTitle.bold()).foregroundStyle(Color.paper)
                    Text("Open Sidekid on your computer, go to PC and choose Connect a phone.").foregroundStyle(Color.quiet)
                }
                Button("Scan the code") { wrong = ""; scanning = true }.buttonStyle(Big(back: .lamp, ink: .night))
                if typing {
                    VStack(spacing: 12) {
                        TextField("What's your child's name?", text: $child).textContentType(.name)
                        TextField("Pairing code", text: $code).textInputAutocapitalization(.characters).autocorrectionDisabled().monospaced()
                        Button("Connect") { accept(Pairing(code: code, child: child, address: nil)) }
                            .buttonStyle(Big(back: .button, ink: .paper))
                            .disabled(code.isEmpty || child.isEmpty)
                    }
                    .textFieldStyle(Field())
                } else {
                    Button("Type the code instead") { withAnimation { typing = true } }.foregroundStyle(Color.quiet).underline()
                }
                if !wrong.isEmpty { Text(wrong).foregroundStyle(Color.stop) }
            }
            .padding(24)
            .padding(.top, 48)
        }
        .scrollBounceBehavior(.basedOnSize)
        .background(Color.night)
        .sheet(isPresented: $scanning) {
            ScanView { text in
                scanning = false
                accept(Pairing(scanned: text))
            }
        }
    }

    private func accept(_ pairing: Pairing?) {
        guard let pairing else { return wrong = String(localized: "That is not a pairing code of Sidekid.") }
        sidekid.pair(pairing)
    }
}

private struct Field: TextFieldStyle {
    func _body(configuration: TextField<Self._Label>) -> some View {
        configuration.padding(16).background(Color.card, in: .rect(cornerRadius: 14)).foregroundStyle(Color.paper)
    }
}

struct Big: ButtonStyle {
    var back: Color
    var ink: Color
    @Environment(\.isEnabled) private var enabled

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.headline)
            .multilineTextAlignment(.center)
            .frame(maxWidth: .infinity, minHeight: 56)
            .foregroundStyle(ink)
            .background(back, in: .rect(cornerRadius: 16))
            .opacity(enabled ? configuration.isPressed ? 0.75 : 1 : 0.4)
    }
}
