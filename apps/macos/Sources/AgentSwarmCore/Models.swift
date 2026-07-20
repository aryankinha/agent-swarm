import CryptoKit
import Foundation

public enum ProjectIdentity {
    /// A loopback daemon is bound to one project. The UI rejects snapshots for
    /// any other root so selecting a folder cannot reveal a different project.
    public static func matches(selectedProject: URL, backendRoot: String) -> Bool {
        let selected = selectedProject
            .standardizedFileURL
            .resolvingSymlinksInPath()
        let backend = URL(fileURLWithPath: backendRoot, isDirectory: true)
            .standardizedFileURL
            .resolvingSymlinksInPath()
        return selected.path == backend.path
    }

    /// HTTP header values must be ASCII. Hashing the canonical UTF-8 path also
    /// avoids exposing the selected path in every request while preserving an
    /// exact binding to the daemon's project.
    public static func bindingHeader(for project: URL) -> String {
        let path = project
            .standardizedFileURL
            .resolvingSymlinksInPath()
            .path
        let digest = SHA256.hash(data: Data(path.utf8))
        return "sha256:" + digest.map { String(format: "%02x", $0) }.joined()
    }
}

public enum TaskStatus: String, Codable, CaseIterable, Hashable, Identifiable, Sendable {
    case todo = "TODO"
    case ready = "READY"
    case running = "RUNNING"
    case verify = "VERIFY"
    case done = "DONE"
    case failed = "FAILED"

    public var id: String { rawValue }

    public var title: String {
        switch self {
        case .todo: "To do"
        case .ready: "Ready"
        case .running: "Running"
        case .verify: "Verify"
        case .done: "Done"
        case .failed: "Failed"
        }
    }
}

public enum WorkerKind: String, Codable, CaseIterable, Hashable, Sendable {
    case backend
    case frontend
    case research
    case documentation
    case testing
    case refactoring
    case security
    case devops = "dev_ops"
    case architecture

    public var title: String {
        switch self {
        case .devops: "DevOps"
        default: rawValue.capitalized
        }
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.singleValueContainer()
        let encoded = try container.decode(String.self)
        let normalized = encoded == "devops" ? "dev_ops" : encoded
        guard let value = Self(rawValue: normalized) else {
            throw DecodingError.dataCorruptedError(
                in: container,
                debugDescription: "Unknown worker kind: \(encoded)"
            )
        }
        self = value
    }

    public func encode(to encoder: Encoder) throws {
        var container = encoder.singleValueContainer()
        try container.encode(rawValue)
    }
}

public struct WorkerContract: Codable, Hashable, Sendable {
    public let goal: String
    public let allowedFiles: [String]
    public let forbiddenFiles: [String]
    public let timeBudgetSeconds: UInt64
    public let tokenBudget: UInt64
    public let expectedOutput: String
    public let validationRules: [String]

    public init(
        goal: String,
        allowedFiles: [String],
        forbiddenFiles: [String],
        timeBudgetSeconds: UInt64,
        tokenBudget: UInt64,
        expectedOutput: String,
        validationRules: [String]
    ) {
        self.goal = goal
        self.allowedFiles = allowedFiles
        self.forbiddenFiles = forbiddenFiles
        self.timeBudgetSeconds = timeBudgetSeconds
        self.tokenBudget = tokenBudget
        self.expectedOutput = expectedOutput
        self.validationRules = validationRules
    }
}

public struct SwarmTask: Codable, Hashable, Identifiable, Sendable {
    public let id: String
    public let title: String
    public let worker: WorkerKind
    public let status: TaskStatus
    public let priority: Int
    public let dependencies: [String]
    public let contract: WorkerContract
    public let attempts: UInt32
    public let maxAttempts: UInt32
    public let createdAt: Date
    public let updatedAt: Date
    public let lastError: String?

    public init(
        id: String,
        title: String,
        worker: WorkerKind,
        status: TaskStatus,
        priority: Int,
        dependencies: [String],
        contract: WorkerContract,
        attempts: UInt32,
        maxAttempts: UInt32,
        createdAt: Date,
        updatedAt: Date,
        lastError: String?
    ) {
        self.id = id
        self.title = title
        self.worker = worker
        self.status = status
        self.priority = priority
        self.dependencies = dependencies
        self.contract = contract
        self.attempts = attempts
        self.maxAttempts = maxAttempts
        self.createdAt = createdAt
        self.updatedAt = updatedAt
        self.lastError = lastError
    }
}

public struct ProjectSnapshot: Codable, Hashable, Sendable {
    public let root: String
    public let vision: String
    public let architecture: String
    public let currentSprint: String
    public let tasks: [SwarmTask]

    public init(
        root: String,
        vision: String,
        architecture: String,
        currentSprint: String,
        tasks: [SwarmTask]
    ) {
        self.root = root
        self.vision = vision
        self.architecture = architecture
        self.currentSprint = currentSprint
        self.tasks = tasks
    }
}

public enum VerificationKind: String, Codable, CaseIterable, Hashable, Sendable {
    case tests
    case lint
    case format
    case staticAnalysis = "static_analysis"
    case security
    case architecture

    public var title: String {
        switch self {
        case .staticAnalysis: "Static analysis"
        default: rawValue.capitalized
        }
    }
}

public struct VerificationEvidence: Codable, Hashable, Sendable {
    public let kind: VerificationKind
    public let passed: Bool
    public let command: String
    public let exitCode: Int?
    public let durationMs: UInt64
    public let output: String

    public init(
        kind: VerificationKind,
        passed: Bool,
        command: String,
        exitCode: Int?,
        durationMs: UInt64,
        output: String
    ) {
        self.kind = kind
        self.passed = passed
        self.command = command
        self.exitCode = exitCode
        self.durationMs = durationMs
        self.output = output
    }
}

/// Gives ordered evidence a unique, stable identity within one immutable report.
/// Branch and integration verification intentionally repeat kinds and commands,
/// so the evidence payload itself cannot safely serve as a collection identity.
public struct IndexedVerificationEvidence: Hashable, Identifiable, Sendable {
    public let id: Int
    public let evidence: VerificationEvidence

    public init(id: Int, evidence: VerificationEvidence) {
        self.id = id
        self.evidence = evidence
    }
}

public struct VerificationReport: Codable, Hashable, Sendable {
    public let taskId: String
    public let passed: Bool
    public let evidence: [VerificationEvidence]

    public init(taskId: String, passed: Bool, evidence: [VerificationEvidence]) {
        self.taskId = taskId
        self.passed = passed
        self.evidence = evidence
    }

    public var indexedEvidence: [IndexedVerificationEvidence] {
        evidence.enumerated().map { index, evidence in
            IndexedVerificationEvidence(id: index, evidence: evidence)
        }
    }
}

public struct BackendHealth: Codable, Hashable, Sendable {
    public let status: String
    public let version: String?
    public let projectRoot: String?
    public let strictSandbox: Bool?
    public let mcoAvailable: Bool?
    public let aoAvailable: Bool?

    public var isHealthy: Bool {
        ["ok", "healthy", "ready"].contains(status.lowercased())
    }

    public init(
        status: String,
        version: String? = nil,
        projectRoot: String? = nil,
        strictSandbox: Bool? = nil,
        mcoAvailable: Bool? = nil,
        aoAvailable: Bool? = nil
    ) {
        self.status = status
        self.version = version
        self.projectRoot = projectRoot
        self.strictSandbox = strictSandbox
        self.mcoAvailable = mcoAvailable
        self.aoAvailable = aoAvailable
    }
}

public struct RunSummary: Codable, Hashable, Sendable {
    public let processed: Int
    public let completed: Int
    public let failed: Int
    public let projectComplete: Bool

    public init(processed: Int, completed: Int, failed: Int, projectComplete: Bool) {
        self.processed = processed
        self.completed = completed
        self.failed = failed
        self.projectComplete = projectComplete
    }
}

public enum TaskBoard {
    /// Returns every public lifecycle column, including empty columns, in the
    /// same stable order used by the backend state machine.
    public static func grouped(_ tasks: [SwarmTask]) -> [TaskStatus: [SwarmTask]] {
        var result = Dictionary(uniqueKeysWithValues: TaskStatus.allCases.map { ($0, [SwarmTask]()) })
        for task in tasks {
            result[task.status, default: []].append(task)
        }
        for status in TaskStatus.allCases {
            result[status]?.sort {
                if $0.priority != $1.priority { return $0.priority > $1.priority }
                if $0.updatedAt != $1.updatedAt { return $0.updatedAt < $1.updatedAt }
                return $0.id < $1.id
            }
        }
        return result
    }
}

public enum AgentSwarmJSON {
    public static func decoder() -> JSONDecoder {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        decoder.dateDecodingStrategy = .custom { decoder in
            let container = try decoder.singleValueContainer()
            let value = try container.decode(String.self)

            let fractional = ISO8601DateFormatter()
            fractional.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
            if let date = fractional.date(from: value) {
                return date
            }

            let standard = ISO8601DateFormatter()
            standard.formatOptions = [.withInternetDateTime]
            if let date = standard.date(from: value) {
                return date
            }

            throw DecodingError.dataCorruptedError(
                in: container,
                debugDescription: "Expected an ISO-8601 timestamp, received \(value)"
            )
        }
        return decoder
    }
}
