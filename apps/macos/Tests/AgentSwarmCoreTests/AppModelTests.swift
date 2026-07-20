import AgentSwarmCore
import Foundation
import XCTest
@testable import AgentSwarmApp

final class AppModelTests: XCTestCase {
    @MainActor
    func testReactivatingSameProjectStartsFreshRefreshAndClearsBusyState() async throws {
        let project = try makeTemporaryProject()
        defer { try? FileManager.default.removeItem(at: project) }
        let snapshot = makeSnapshot(root: canonicalPath(project), tasks: [])
        let backend = SuspendedSnapshotBackend(root: snapshot.root)
        let model = AppModel(backend: backend)
        try model.activate(project, persist: false)

        let firstRefresh = Task { @MainActor in
            await model.refresh()
        }
        let issuedInitialRequest = await backend.waitForSnapshotRequests(1)
        XCTAssertTrue(issuedInitialRequest)
        XCTAssertTrue(model.isRefreshing)

        try model.activate(project, persist: false)
        XCTAssertFalse(model.isRefreshing)

        let secondRefresh = Task { @MainActor in
            await model.refresh()
        }
        let issuedReplacement = await backend.waitForSnapshotRequests(2)
        XCTAssertTrue(issuedReplacement)

        await backend.resumeAll(with: snapshot)
        await firstRefresh.value
        await secondRefresh.value

        XCTAssertFalse(model.isRefreshing)
        XCTAssertEqual(model.snapshot, snapshot)
    }

    @MainActor
    func testTaskRevisionRefreshReloadsSelectedVerification() async throws {
        let project = try makeTemporaryProject()
        defer { try? FileManager.default.removeItem(at: project) }
        let firstTask = makeTask(status: .ready, updatedAt: Date(timeIntervalSince1970: 1))
        let firstSnapshot = makeSnapshot(root: canonicalPath(project), tasks: [firstTask])
        let backend = MutableBackend(snapshot: firstSnapshot)
        let model = AppModel(backend: backend)
        try model.activate(project, persist: false)
        await model.refresh()

        model.selectedTaskID = firstTask.id
        await model.loadVerification(for: firstTask)
        XCTAssertEqual(model.verificationState(for: firstTask.id), .unavailable)

        let completedTask = makeTask(status: .done, updatedAt: Date(timeIntervalSince1970: 2))
        let report = makeReport(taskID: completedTask.id)
        await backend.update(
            snapshot: makeSnapshot(root: canonicalPath(project), tasks: [completedTask]),
            report: report
        )
        await model.refresh()

        XCTAssertEqual(model.verificationState(for: completedTask.id), .available(report))
    }

    @MainActor
    func testRunCompletionForcesSelectedVerificationReload() async throws {
        let project = try makeTemporaryProject()
        defer { try? FileManager.default.removeItem(at: project) }
        let task = makeTask(status: .ready, updatedAt: Date(timeIntervalSince1970: 1))
        let snapshot = makeSnapshot(root: canonicalPath(project), tasks: [task])
        let report = makeReport(taskID: task.id)
        let backend = MutableBackend(snapshot: snapshot, reportAfterRun: report)
        let model = AppModel(backend: backend)
        try model.activate(project, persist: false)
        await model.refresh()

        model.selectedTaskID = task.id
        await model.loadVerification(for: task)
        XCTAssertEqual(model.verificationState(for: task.id), .unavailable)

        await model.runReadyTasks()

        XCTAssertEqual(model.verificationState(for: task.id), .available(report))
    }

    @MainActor
    func testForcedVerificationRefreshOvertakesSameProjectRefresh() async throws {
        let project = try makeTemporaryProject()
        defer { try? FileManager.default.removeItem(at: project) }
        let task = makeTask(status: .verify, updatedAt: Date(timeIntervalSince1970: 1))
        let snapshot = makeSnapshot(root: canonicalPath(project), tasks: [task])
        let oldReport = makeReport(taskID: task.id, output: "branch evidence")
        let newReport = makeReport(taskID: task.id, output: "integrated evidence")
        let backend = MutableBackend(snapshot: snapshot, report: oldReport)
        let model = AppModel(backend: backend)
        try model.activate(project, persist: false)
        await model.refresh()
        model.selectedTaskID = task.id
        await model.loadVerification(for: task)

        await backend.suspendNextSnapshot()
        let periodicRefresh = Task { @MainActor in
            await model.refresh(silent: true)
        }
        let periodicRequestStarted = await backend.waitForSnapshotRequests(2)
        XCTAssertTrue(periodicRequestStarted)
        await backend.update(snapshot: snapshot, report: newReport)

        await model.refresh(silent: true, reloadSelectedVerification: true)
        XCTAssertEqual(model.verificationState(for: task.id), .available(newReport))

        await backend.resumeSnapshots()
        await periodicRefresh.value
        XCTAssertEqual(model.verificationState(for: task.id), .available(newReport))
    }

    @MainActor
    func testSupersededVerificationResponseCannotOverwriteForcedReload() async throws {
        let project = try makeTemporaryProject()
        defer { try? FileManager.default.removeItem(at: project) }
        let task = makeTask(status: .verify, updatedAt: Date(timeIntervalSince1970: 1))
        let snapshot = makeSnapshot(root: canonicalPath(project), tasks: [task])
        let oldReport = makeReport(taskID: task.id, output: "old evidence")
        let newReport = makeReport(taskID: task.id, output: "new evidence")
        let backend = MutableBackend(snapshot: snapshot, report: oldReport)
        let model = AppModel(backend: backend)
        try model.activate(project, persist: false)
        await model.refresh()
        model.selectedTaskID = task.id

        await backend.suspendNextVerification()
        let oldLoad = Task { @MainActor in
            await model.loadVerification(for: task)
        }
        let oldVerificationStarted = await backend.waitForVerificationRequests(1)
        XCTAssertTrue(oldVerificationStarted)
        await backend.update(snapshot: snapshot, report: newReport)

        await model.refresh(silent: true, reloadSelectedVerification: true)
        XCTAssertEqual(model.verificationState(for: task.id), .available(newReport))

        await backend.resumeVerifications()
        await oldLoad.value
        XCTAssertEqual(model.verificationState(for: task.id), .available(newReport))
    }

    @MainActor
    func testProjectActivationScopesRunBusyStateToNewestRun() async throws {
        let firstProject = try makeTemporaryProject()
        let secondProject = try makeTemporaryProject()
        defer {
            try? FileManager.default.removeItem(at: firstProject)
            try? FileManager.default.removeItem(at: secondProject)
        }
        let backend = SuspendedRunBackend()
        let model = AppModel(backend: backend)
        try model.activate(firstProject, persist: false)

        let firstRun = Task { @MainActor in
            await model.runReadyTasks()
        }
        let firstRunStarted = await backend.waitForRunRequests(1)
        XCTAssertTrue(firstRunStarted)
        XCTAssertTrue(model.isRunning)

        try model.activate(secondProject, persist: false)
        XCTAssertFalse(model.isRunning)
        let secondRun = Task { @MainActor in
            await model.runReadyTasks()
        }
        let secondRunStarted = await backend.waitForRunRequests(2)
        XCTAssertTrue(secondRunStarted)
        XCTAssertTrue(model.isRunning)

        await backend.resumeRun(0)
        await firstRun.value
        XCTAssertTrue(model.isRunning, "The superseded run must not clear the new run's busy state")

        await backend.resumeRun(1)
        await secondRun.value
        XCTAssertFalse(model.isRunning)
        XCTAssertEqual(model.snapshot?.root, canonicalPath(secondProject))
    }

    @MainActor
    func testForgettingProjectClearsRunBusyStateAndInvalidatesCompletion() async throws {
        let project = try makeTemporaryProject()
        defer { try? FileManager.default.removeItem(at: project) }
        let backend = SuspendedRunBackend()
        let model = AppModel(backend: backend)
        try model.activate(project, persist: false)

        let run = Task { @MainActor in
            await model.runReadyTasks()
        }
        let runStarted = await backend.waitForRunRequests(1)
        XCTAssertTrue(runStarted)
        XCTAssertTrue(model.isRunning)

        model.forgetProject()
        XCTAssertFalse(model.isRunning)
        await backend.resumeRun(0)
        await run.value

        XCTAssertFalse(model.isRunning)
        XCTAssertNil(model.projectURL)
        XCTAssertNil(model.presentedError)
    }

    @MainActor
    func testSupersededRunDoesNotPresentFailureAfterAwaitedRefresh() async throws {
        let firstProject = try makeTemporaryProject()
        let secondProject = try makeTemporaryProject()
        defer {
            try? FileManager.default.removeItem(at: firstProject)
            try? FileManager.default.removeItem(at: secondProject)
        }
        let firstSnapshot = makeSnapshot(root: canonicalPath(firstProject), tasks: [])
        let backend = SuspendedSnapshotBackend(
            root: firstSnapshot.root,
            runSummary: RunSummary(
                processed: 1,
                completed: 0,
                failed: 1,
                projectComplete: false
            )
        )
        let model = AppModel(backend: backend)
        try model.activate(firstProject, persist: false)

        let run = Task { @MainActor in
            await model.runReadyTasks()
        }
        let refreshStarted = await backend.waitForSnapshotRequests(1)
        XCTAssertTrue(refreshStarted)
        try model.activate(secondProject, persist: false)
        await backend.resumeAll(with: firstSnapshot)
        await run.value

        XCTAssertNil(model.presentedError)
        XCTAssertEqual(model.projectURL, secondProject.standardizedFileURL)
    }

    @MainActor
    func testVerificationRejectsReportForDifferentTask() async throws {
        let project = try makeTemporaryProject()
        defer { try? FileManager.default.removeItem(at: project) }
        let task = makeTask(status: .verify, updatedAt: Date(timeIntervalSince1970: 1))
        let snapshot = makeSnapshot(root: canonicalPath(project), tasks: [task])
        let backend = MutableBackend(
            snapshot: snapshot,
            report: makeReport(taskID: "another-task")
        )
        let model = AppModel(backend: backend)
        try model.activate(project, persist: false)
        await model.refresh()
        model.selectedTaskID = task.id

        await model.loadVerification(for: task)

        guard case let .failed(message) = model.verificationState(for: task.id) else {
            return XCTFail("A mismatched report must be surfaced as failed evidence")
        }
        XCTAssertTrue(message.contains("another-task"))
        XCTAssertTrue(message.contains(task.id))
    }
}

private actor SuspendedSnapshotBackend: BackendServing {
    private let root: String
    private let runSummary: RunSummary
    private var requestCount = 0
    private var continuations: [CheckedContinuation<ProjectSnapshot, Never>] = []

    init(
        root: String,
        runSummary: RunSummary = RunSummary(
            processed: 0,
            completed: 0,
            failed: 0,
            projectComplete: false
        )
    ) {
        self.root = root
        self.runSummary = runSummary
    }

    func health() async throws -> BackendHealth {
        BackendHealth(status: "ok", projectRoot: root)
    }

    func snapshot(projectRoot _: URL) async throws -> ProjectSnapshot {
        requestCount += 1
        return await withCheckedContinuation { continuation in
            continuations.append(continuation)
        }
    }

    func tasks(projectRoot _: URL) async throws -> [SwarmTask] { [] }

    func verification(taskID _: String, projectRoot _: URL) async throws -> VerificationReport? {
        nil
    }

    func runOnce(projectRoot _: URL) async throws -> RunSummary {
        runSummary
    }

    func waitForSnapshotRequests(_ expected: Int) async -> Bool {
        for _ in 0 ..< 200 {
            if requestCount >= expected { return true }
            try? await Task.sleep(for: .milliseconds(10))
        }
        return false
    }

    func resumeAll(with snapshot: ProjectSnapshot) {
        let pending = continuations
        continuations.removeAll()
        for continuation in pending {
            continuation.resume(returning: snapshot)
        }
    }
}

private actor MutableBackend: BackendServing {
    private var currentSnapshot: ProjectSnapshot
    private var currentReport: VerificationReport?
    private let reportAfterRun: VerificationReport?
    private var snapshotRequestCount = 0
    private var snapshotsToSuspend = 0
    private var snapshotContinuations: [CheckedContinuation<Void, Never>] = []
    private var verificationRequestCount = 0
    private var verificationsToSuspend = 0
    private var verificationContinuations: [CheckedContinuation<Void, Never>] = []

    init(
        snapshot: ProjectSnapshot,
        report: VerificationReport? = nil,
        reportAfterRun: VerificationReport? = nil
    ) {
        currentSnapshot = snapshot
        currentReport = report
        self.reportAfterRun = reportAfterRun
    }

    func health() async throws -> BackendHealth {
        BackendHealth(status: "ok", projectRoot: currentSnapshot.root)
    }

    func snapshot(projectRoot _: URL) async throws -> ProjectSnapshot {
        snapshotRequestCount += 1
        let snapshot = currentSnapshot
        if snapshotsToSuspend > 0 {
            snapshotsToSuspend -= 1
            await withCheckedContinuation { continuation in
                snapshotContinuations.append(continuation)
            }
        }
        return snapshot
    }

    func tasks(projectRoot _: URL) async throws -> [SwarmTask] {
        currentSnapshot.tasks
    }

    func verification(taskID _: String, projectRoot _: URL) async throws -> VerificationReport? {
        verificationRequestCount += 1
        let report = currentReport
        if verificationsToSuspend > 0 {
            verificationsToSuspend -= 1
            await withCheckedContinuation { continuation in
                verificationContinuations.append(continuation)
            }
        }
        return report
    }

    func runOnce(projectRoot _: URL) async throws -> RunSummary {
        currentReport = reportAfterRun
        return RunSummary(processed: 1, completed: 1, failed: 0, projectComplete: true)
    }

    func update(snapshot: ProjectSnapshot, report: VerificationReport?) {
        currentSnapshot = snapshot
        currentReport = report
    }

    func suspendNextSnapshot() {
        snapshotsToSuspend += 1
    }

    func waitForSnapshotRequests(_ expected: Int) async -> Bool {
        for _ in 0 ..< 200 {
            if snapshotRequestCount >= expected { return true }
            try? await Task.sleep(for: .milliseconds(10))
        }
        return false
    }

    func resumeSnapshots() {
        let pending = snapshotContinuations
        snapshotContinuations.removeAll()
        for continuation in pending {
            continuation.resume()
        }
    }

    func suspendNextVerification() {
        verificationsToSuspend += 1
    }

    func waitForVerificationRequests(_ expected: Int) async -> Bool {
        for _ in 0 ..< 200 {
            if verificationRequestCount >= expected { return true }
            try? await Task.sleep(for: .milliseconds(10))
        }
        return false
    }

    func resumeVerifications() {
        let pending = verificationContinuations
        verificationContinuations.removeAll()
        for continuation in pending {
            continuation.resume()
        }
    }
}

private actor SuspendedRunBackend: BackendServing {
    private var requestCount = 0
    private var continuations: [Int: CheckedContinuation<RunSummary, Never>] = [:]

    func health() async throws -> BackendHealth {
        BackendHealth(status: "ok")
    }

    func snapshot(projectRoot: URL) async throws -> ProjectSnapshot {
        makeSnapshot(root: canonicalPath(projectRoot), tasks: [])
    }

    func tasks(projectRoot _: URL) async throws -> [SwarmTask] { [] }

    func verification(taskID _: String, projectRoot _: URL) async throws -> VerificationReport? {
        nil
    }

    func runOnce(projectRoot _: URL) async throws -> RunSummary {
        let request = requestCount
        requestCount += 1
        return await withCheckedContinuation { continuation in
            continuations[request] = continuation
        }
    }

    func waitForRunRequests(_ expected: Int) async -> Bool {
        for _ in 0 ..< 200 {
            if requestCount >= expected { return true }
            try? await Task.sleep(for: .milliseconds(10))
        }
        return false
    }

    func resumeRun(_ request: Int) {
        continuations.removeValue(forKey: request)?.resume(
            returning: RunSummary(
                processed: 0,
                completed: 0,
                failed: 0,
                projectComplete: false
            )
        )
    }
}

private func makeTemporaryProject() throws -> URL {
    let url = FileManager.default.temporaryDirectory
        .appendingPathComponent("agentswarm-app-model-\(UUID().uuidString)", isDirectory: true)
    try FileManager.default.createDirectory(at: url, withIntermediateDirectories: false)
    return url
}

private func canonicalPath(_ url: URL) -> String {
    url.standardizedFileURL.resolvingSymlinksInPath().path
}

private func makeSnapshot(root: String, tasks: [SwarmTask]) -> ProjectSnapshot {
    ProjectSnapshot(
        root: root,
        vision: "vision",
        architecture: "architecture",
        currentSprint: "sprint",
        tasks: tasks
    )
}

private func makeTask(status: TaskStatus, updatedAt: Date) -> SwarmTask {
    SwarmTask(
        id: "task-1",
        title: "Test task",
        worker: .testing,
        status: status,
        priority: 1,
        dependencies: [],
        contract: WorkerContract(
            goal: "test",
            allowedFiles: ["tests"],
            forbiddenFiles: [],
            timeBudgetSeconds: 60,
            tokenBudget: 100,
            expectedOutput: "passing evidence",
            validationRules: ["swift test"]
        ),
        attempts: status == .done ? 1 : 0,
        maxAttempts: 2,
        createdAt: Date(timeIntervalSince1970: 0),
        updatedAt: updatedAt,
        lastError: nil
    )
}

private func makeReport(taskID: String, output: String = "passed") -> VerificationReport {
    VerificationReport(
        taskId: taskID,
        passed: true,
        evidence: [
            VerificationEvidence(
                kind: .tests,
                passed: true,
                command: "swift test",
                exitCode: 0,
                durationMs: 10,
                output: output
            ),
        ]
    )
}
