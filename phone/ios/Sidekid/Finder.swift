import Foundation

/// Looks for PCs with Sidekid on the network. iOS only allows that through Bonjour itself.
final class Finder: NSObject, NetServiceBrowserDelegate, NetServiceDelegate {
    private let browser = NetServiceBrowser()
    private var found: [NetService] = []
    var onAddress: ((String) -> Void)?

    func start() {
        browser.delegate = self
        browser.searchForServices(ofType: "_sidekid._tcp.", inDomain: "local.")
    }

    func stop() {
        browser.stop()
        found = []
    }

    func netServiceBrowser(_: NetServiceBrowser, didFind service: NetService, moreComing _: Bool) {
        found.append(service)
        service.delegate = self
        service.resolve(withTimeout: 5)
    }

    func netServiceDidResolveAddress(_ service: NetService) {
        for data in service.addresses ?? [] {
            data.withUnsafeBytes { raw in
                guard let any = raw.baseAddress?.assumingMemoryBound(to: sockaddr.self), any.pointee.sa_family == UInt8(AF_INET) else { return }
                var host = [CChar](repeating: 0, count: Int(NI_MAXHOST))
                if getnameinfo(any, socklen_t(data.count), &host, socklen_t(host.count), nil, 0, NI_NUMERICHOST) == 0 {
                    onAddress?("\(String(cString: host)):\(service.port)")
                }
            }
        }
    }
}
