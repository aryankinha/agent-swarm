import Foundation

public enum ProjectBookmarkError: Error, LocalizedError, Sendable {
    case notDirectory
    case unavailable

    public var errorDescription: String? {
        switch self {
        case .notDirectory:
            "Choose a project folder, not a file."
        case .unavailable:
            "The saved project folder is no longer available. Choose it again."
        }
    }
}

/// Persists only the security-scoped bookmark needed to reopen the selected
/// project. Project contents and task data remain in the project itself.
public struct ProjectBookmarkStore {
    private let defaults: UserDefaults
    private let key: String

    public init(
        defaults: UserDefaults = .standard,
        key: String = "agentswarm.selected-project.security-scoped-bookmark"
    ) {
        self.defaults = defaults
        self.key = key
    }

    public func save(_ url: URL) throws {
        guard try url.resourceValues(forKeys: [.isDirectoryKey]).isDirectory == true else {
            throw ProjectBookmarkError.notDirectory
        }
        let bookmark = try url.bookmarkData(
            options: .withSecurityScope,
            includingResourceValuesForKeys: [.isDirectoryKey, .nameKey],
            relativeTo: nil
        )
        defaults.set(bookmark, forKey: key)
    }

    public func restore() throws -> URL? {
        guard let data = defaults.data(forKey: key) else { return nil }
        var isStale = false
        let url = try URL(
            resolvingBookmarkData: data,
            options: [.withSecurityScope, .withoutUI],
            relativeTo: nil,
            bookmarkDataIsStale: &isStale
        )
        let started = url.startAccessingSecurityScopedResource()
        defer {
            if started {
                url.stopAccessingSecurityScopedResource()
            }
        }
        do {
            guard try url.resourceValues(forKeys: [.isDirectoryKey]).isDirectory == true else {
                throw ProjectBookmarkError.unavailable
            }
            if isStale {
                try save(url)
            }
        } catch {
            throw ProjectBookmarkError.unavailable
        }
        return url
    }

    public func clear() {
        defaults.removeObject(forKey: key)
    }
}
