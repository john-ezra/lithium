import Foundation
import Security

/// Where the phone keeps its pairing: the one thing the app keeps at all, as a password is kept, on this phone alone. It
/// is never synchronized, never restored to another phone from a backup, and readable once the phone has been unlocked
/// since it started, so that the app can link as it opens.
enum Keychain {
    private static var query: [CFString: Any] {
        [
            kSecClass: kSecClassGenericPassword,
            kSecAttrService: "null.lithium.ios",
            kSecAttrAccount: "pairing",
            kSecAttrSynchronizable: false,
            kSecUseDataProtectionKeychain: true,
        ]
    }

    /// What the library wrote of the pairing, where the phone is paired.
    static func read() -> String? {
        var asked = query
        asked[kSecReturnData] = true
        asked[kSecMatchLimit] = kSecMatchLimitOne
        var found: CFTypeRef?
        guard SecItemCopyMatching(asked as CFDictionary, &found) == errSecSuccess, let data = found as? Data else {
            return nil
        }
        return String(data: data, encoding: .utf8)
    }

    /// Keeps `kept` in place of any pairing kept before. Whether it was kept.
    static func write(_ kept: String) -> Bool {
        forget()
        var added = query
        added[kSecValueData] = Data(kept.utf8)
        added[kSecAttrAccessible] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        return SecItemAdd(added as CFDictionary, nil) == errSecSuccess
    }

    static func forget() {
        SecItemDelete(query as CFDictionary)
    }
}
