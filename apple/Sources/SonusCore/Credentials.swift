import CryptoKit
import Foundation
import Security

/// Subsonic token authentication. The token and salt together are a reusable secret.
/// The password is used only to compute the token; it is never stored.
public struct Login: Codable, Sendable {
    let baseURL: URL
    public var server: String { baseURL.absoluteString }
    public let user: String
    public let salt: String
    public let token: String

    public let apiKey: String?

    static func address(_ server: String) throws -> URL {
        let address = server.trimmingCharacters(in: .whitespacesAndNewlines)
        let absolute = address.contains("://") ? address : "https://" + address
        guard !address.isEmpty, var parts = URLComponents(string: absolute),
              let scheme = parts.scheme?.lowercased(), ["http", "https"].contains(scheme),
              let host = parts.encodedHost, !host.isEmpty, (!host.contains("%") || host.hasPrefix("[")),
              parts.user == nil, parts.password == nil, parts.query == nil, parts.fragment == nil,
              parts.port.map({ (1...65535).contains($0) }) ?? (parts.rangeOfPort == nil) else { throw APIError.invalidServer }
        parts.scheme = scheme
        while parts.percentEncodedPath.hasSuffix("/") { parts.percentEncodedPath.removeLast() }
        guard let url = parts.url else { throw APIError.invalidServer }
        return url
    }

    public init(server: String, user: String, salt: String, token: String) throws {
        let account = user.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !account.isEmpty, !salt.isEmpty, !token.isEmpty else { throw APIError.invalidLogin }
        self.baseURL = try Self.address(server)
        self.apiKey = nil
        self.user = account
        self.salt = salt
        self.token = token
    }

    init(server: String, user: String, password: String) throws {
        var rng = SystemRandomNumberGenerator()
        let salt = (0..<16).map { _ in String(format: "%02x", UInt8.random(in: .min ... .max, using: &rng)) }.joined()
        // MD5 is required by the Subsonic wire protocol; do not use it as a password hash elsewhere.
        let token = Insecure.MD5.hash(data: Data((password + salt).utf8)).map { String(format: "%02x", $0) }.joined()
        try self.init(server: server, user: user, salt: salt, token: token)
    }

    init(server: String, user: String, apiKey: String) throws {
        guard !apiKey.isEmpty else { throw APIError.invalidLogin }
        baseURL = try Self.address(server); self.user = user; self.apiKey = apiKey
        salt = ""; token = ""
    }

    private enum CodingKeys: String, CodingKey { case baseURL = "server", user, salt, token, apiKey }

    public init(from decoder: Decoder) throws {
        let fields = try decoder.container(keyedBy: CodingKeys.self)
        if let key = try fields.decodeIfPresent(String.self, forKey: .apiKey) {
            try self.init(server: fields.decode(String.self, forKey: .baseURL), user: fields.decode(String.self, forKey: .user), apiKey: key); return
        }
        try self.init(server: fields.decode(String.self, forKey: .baseURL), user: fields.decode(String.self, forKey: .user),
                      salt: fields.decode(String.self, forKey: .salt), token: fields.decode(String.self, forKey: .token))
    }
}

public enum CredentialStore {
    private static var item: [String: Any] {
        [kSecClass as String: kSecClassGenericPassword,
         kSecAttrService as String: "com.creeperux.sonus.subsonic",
         kSecAttrAccount as String: "current-login"]
    }

    public static func load() throws -> Login? {
        var query = item
        query[kSecReturnData as String] = true
        query[kSecMatchLimit as String] = kSecMatchLimitOne
        var result: CFTypeRef?
        let status = SecItemCopyMatching(query as CFDictionary, &result)
        if status == errSecItemNotFound { return nil }
        try check(status)
        guard let data = result as? Data else { throw APIError.invalidLogin }
        return try JSONDecoder().decode(Login.self, from: data)
    }

    public static func save(_ login: Login) throws {
        var attributes: [String: Any] = [kSecValueData as String: try JSONEncoder().encode(login)]
        #if os(iOS)
        attributes[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        #endif
        // Update rather than delete/reinsert: an unsuccessful save must not erase a valid login.
        let status = SecItemAdd(item.merging(attributes) { _, value in value } as CFDictionary, nil)
        if status == errSecDuplicateItem {
            try check(SecItemUpdate(item as CFDictionary, attributes as CFDictionary))
        } else {
            try check(status)
        }
    }

    public static func clear() throws {
        let status = SecItemDelete(item as CFDictionary)
        if status != errSecItemNotFound { try check(status) }
    }

    private static func check(_ status: OSStatus) throws {
        guard status == errSecSuccess else { throw NSError(domain: NSOSStatusErrorDomain, code: Int(status)) }
    }
}
