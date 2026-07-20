import Foundation

public protocol BackendServing: Sendable {
    func health() async throws -> BackendHealth
    func snapshot(projectRoot: URL) async throws -> ProjectSnapshot
    func tasks(projectRoot: URL) async throws -> [SwarmTask]
    func verification(taskID: String, projectRoot: URL) async throws -> VerificationReport?
    func runOnce(projectRoot: URL) async throws -> RunSummary
}

public struct BackendRoutes: Hashable, Sendable {
    public let health: String
    public let snapshot: String
    public let tasks: String
    public let events: String

    public init(
        health: String = "/health",
        snapshot: String = "/api/state",
        tasks: String = "/api/tasks",
        events: String = "/api/events"
    ) {
        self.health = health
        self.snapshot = snapshot
        self.tasks = tasks
        self.events = events
    }
}

public enum BackendClientError: Error, LocalizedError, Equatable, Sendable {
    case nonLocalEndpoint(String)
    case malformedResponse
    case httpStatus(Int, String)
    case invalidPayload(String)

    public var errorDescription: String? {
        switch self {
        case let .nonLocalEndpoint(endpoint):
            "AgentSwarm only connects to a loopback backend. Rejected \(endpoint)."
        case .malformedResponse:
            "The local backend returned a malformed response."
        case let .httpStatus(status, message):
            message.isEmpty
                ? "The local backend returned HTTP \(status)."
                : "The local backend returned HTTP \(status): \(message)"
        case let .invalidPayload(message):
            "The local backend response could not be decoded: \(message)"
        }
    }
}

public actor BackendClient: BackendServing {
    public static let defaultBaseURL = URL(string: "http://127.0.0.1:18790")!

    private let baseURL: URL
    private let routes: BackendRoutes
    private let redirectDelegate: LoopbackRedirectDelegate
    private let session: URLSession

    public init(
        baseURL: URL = BackendClient.defaultBaseURL,
        routes: BackendRoutes = BackendRoutes()
    ) throws {
        guard Self.isLoopback(baseURL) else {
            throw BackendClientError.nonLocalEndpoint(baseURL.absoluteString)
        }
        self.baseURL = baseURL
        self.routes = routes
        let redirectDelegate = LoopbackRedirectDelegate()
        self.redirectDelegate = redirectDelegate
        let configuration = URLSessionConfiguration.ephemeral
        configuration.timeoutIntervalForRequest = 8
        configuration.timeoutIntervalForResource = 3_600
        configuration.waitsForConnectivity = false
        configuration.requestCachePolicy = .reloadIgnoringLocalCacheData
        self.session = URLSession(
            configuration: configuration,
            delegate: redirectDelegate,
            delegateQueue: nil
        )
    }

    public nonisolated static func isLoopback(_ url: URL) -> Bool {
        guard url.scheme?.lowercased() == "http",
              url.user == nil,
              url.password == nil,
              let host = url.host?.lowercased()
        else {
            return false
        }
        return host == "localhost" || host == "127.0.0.1" || host == "::1"
    }

    public func health() async throws -> BackendHealth {
        let data = try await get(path: routes.health, projectRoot: nil)
        if let health = try? AgentSwarmJSON.decoder().decode(BackendHealth.self, from: data) {
            return health
        }

        let value = String(decoding: data, as: UTF8.self)
            .trimmingCharacters(in: .whitespacesAndNewlines)
        guard !value.isEmpty else {
            throw BackendClientError.invalidPayload("empty health response")
        }
        return BackendHealth(status: value)
    }

    public func snapshot(projectRoot: URL) async throws -> ProjectSnapshot {
        let data = try await get(path: routes.snapshot, projectRoot: projectRoot)
        let decoder = AgentSwarmJSON.decoder()
        if let snapshot = try? decoder.decode(ProjectSnapshot.self, from: data) {
            return snapshot
        }
        if let envelope = try? decoder.decode(SnapshotEnvelope.self, from: data),
           let snapshot = envelope.snapshot ?? envelope.data
        {
            return snapshot
        }
        throw invalidPayload(data)
    }

    public func tasks(projectRoot: URL) async throws -> [SwarmTask] {
        let data = try await get(path: routes.tasks, projectRoot: projectRoot)
        let decoder = AgentSwarmJSON.decoder()
        if let tasks = try? decoder.decode([SwarmTask].self, from: data) {
            return tasks
        }
        if let envelope = try? decoder.decode(TasksEnvelope.self, from: data),
           let tasks = envelope.tasks ?? envelope.data
        {
            return tasks
        }
        throw invalidPayload(data)
    }

    public func verification(taskID: String, projectRoot: URL) async throws -> VerificationReport? {
        let data = try await get(
            path: "\(routes.tasks)/\(taskID)/verification",
            projectRoot: projectRoot
        )
        let decoder = AgentSwarmJSON.decoder()
        do {
            return try decoder.decode(VerificationReport?.self, from: data)
        } catch {
            throw invalidPayload(data)
        }
    }

    public func runOnce(projectRoot: URL) async throws -> RunSummary {
        let data = try await request(
            method: "POST",
            path: "/api/run-once",
            projectRoot: projectRoot
        )
        do {
            return try AgentSwarmJSON.decoder().decode(RunSummary.self, from: data)
        } catch {
            throw invalidPayload(data)
        }
    }

    private func get(
        path: String,
        projectRoot: URL?,
        queryItems: [URLQueryItem] = []
    ) async throws -> Data {
        try await request(
            method: "GET",
            path: path,
            projectRoot: projectRoot,
            queryItems: queryItems
        )
    }

    private func request(
        method: String,
        path: String,
        projectRoot: URL?,
        queryItems: [URLQueryItem] = []
    ) async throws -> Data {
        var components = URLComponents(url: baseURL, resolvingAgainstBaseURL: false)
        let route = path.hasPrefix("/") ? path : "/\(path)"
        let basePath = components?.path.trimmingCharacters(in: CharacterSet(charactersIn: "/")) ?? ""
        components?.path = basePath.isEmpty ? route : "/\(basePath)\(route)"
        components?.queryItems = queryItems.isEmpty ? nil : queryItems
        guard let url = components?.url else {
            throw BackendClientError.nonLocalEndpoint(baseURL.absoluteString)
        }

        var request = URLRequest(url: url)
        request.httpMethod = method
        request.timeoutInterval = method == "POST" ? 3_600 : 8
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        if let projectRoot {
            request.setValue(
                ProjectIdentity.bindingHeader(for: projectRoot),
                forHTTPHeaderField: "X-AgentSwarm-Project-Root"
            )
        }

        let (data, response) = try await session.data(for: request)
        guard let response = response as? HTTPURLResponse else {
            throw BackendClientError.malformedResponse
        }
        guard (200 ... 299).contains(response.statusCode) else {
            let body = String(decoding: data.prefix(512), as: UTF8.self)
                .trimmingCharacters(in: .whitespacesAndNewlines)
            throw BackendClientError.httpStatus(response.statusCode, body)
        }
        return data
    }

    private func invalidPayload(_ data: Data) -> BackendClientError {
        let preview = String(decoding: data.prefix(512), as: UTF8.self)
            .trimmingCharacters(in: .whitespacesAndNewlines)
        return .invalidPayload(preview.isEmpty ? "empty response" : preview)
    }
}

private final class LoopbackRedirectDelegate: NSObject, URLSessionTaskDelegate, @unchecked Sendable {
    func urlSession(
        _ session: URLSession,
        task: URLSessionTask,
        willPerformHTTPRedirection response: HTTPURLResponse,
        newRequest request: URLRequest,
        completionHandler: @escaping (URLRequest?) -> Void
    ) {
        guard let target = request.url, BackendClient.isLoopback(target) else {
            completionHandler(nil)
            return
        }
        completionHandler(request)
    }
}

private struct SnapshotEnvelope: Decodable {
    let snapshot: ProjectSnapshot?
    let data: ProjectSnapshot?
}

private struct TasksEnvelope: Decodable {
    let tasks: [SwarmTask]?
    let data: [SwarmTask]?
}
