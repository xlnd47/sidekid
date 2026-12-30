import Foundation
import Security

/// The link with the PC. The code gives access to it, so it is in the keychain and stays on this phone.
struct Pairing: Codable, Equatable {
    var code: String
    var child: String
    /// Where the PC was when you scanned the code. Usually it is found by itself.
    var address: String?
    /// What the PC gave at home to come in from outside the house. Only the Rust part understands it.
    var road: String?

    /// `sidekid:pair?code=...&name=...&at=...`, as the app on your computer shows it.
    init?(scanned text: String) {
        guard let parts = URLComponents(string: text), parts.scheme == "sidekid" else { return nil }
        func value(_ name: String) -> String? { parts.queryItems?.first { $0.name == name }?.value }
        guard let code = value("code"), let child = value("name") else { return nil }
        self.init(code: code, child: child, address: value("at"))
    }

    init?(code: String, child: String, address: String?) {
        let child = child.trimmingCharacters(in: .whitespacesAndNewlines)
        guard sidekid_code_is_right(code), !child.isEmpty else { return nil }
        (self.code, self.child, self.address, road) = (code, child, address, nil)
    }

    private static let place: [CFString: Any] = [
        kSecClass: kSecClassGenericPassword, kSecAttrService: "sidekid", kSecAttrAccount: "pairing",
    ]

    /// `closed`: after a restart the keychain only opens once the phone has been unlocked. Then we do not know yet.
    static func load() -> (pairing: Pairing?, closed: Bool) {
        var found: CFTypeRef?
        let ask = place.merging([kSecReturnData: true]) { $1 }
        let result = SecItemCopyMatching(ask as CFDictionary, &found)
        guard result == errSecSuccess, let data = found as? Data else { return (nil, result != errSecItemNotFound) }
        return (try? JSONDecoder().decode(Pairing.self, from: data), false)
    }

    @discardableResult
    func save() -> Bool {
        guard let data = try? JSONEncoder().encode(self) else { return false }
        Self.forget()
        let new = Self.place.merging([
            kSecValueData: data, kSecAttrAccessible: kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly,
        ]) { $1 }
        return SecItemAdd(new as CFDictionary, nil) == errSecSuccess
    }

    static func forget() { SecItemDelete(place as CFDictionary) }
}
