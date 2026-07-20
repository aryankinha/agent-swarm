import XCTest
@testable import AgentSwarmCore

final class ModelsTests: XCTestCase {
    func testDecodesRustProjectSnapshot() throws {
        let json = #"""
        {
          "root": "/tmp/sample",
          "vision": "# Project Vision\n\nShip safely.",
          "architecture": "# Architecture",
          "current_sprint": "# Current Sprint",
          "tasks": [
            {
              "id": "task-1",
              "title": "Verify the sandbox",
              "worker": "security",
              "status": "VERIFY",
              "priority": 9,
              "dependencies": ["task-0"],
              "contract": {
                "goal": "Prove scoped access",
                "allowed_files": ["apps/macos/"],
                "forbidden_files": [".project-ai/brain/"],
                "time_budget_seconds": 300,
                "token_budget": 1200,
                "expected_output": "Passing canary evidence",
                "validation_rules": ["swift test"]
              },
              "attempts": 1,
              "max_attempts": 2,
              "created_at": "2026-07-19T08:15:30Z",
              "updated_at": "2026-07-19T08:16:31.125Z",
              "last_error": null
            }
          ]
        }
        """#

        let snapshot = try AgentSwarmJSON.decoder().decode(
            ProjectSnapshot.self,
            from: Data(json.utf8)
        )

        XCTAssertEqual(snapshot.root, "/tmp/sample")
        XCTAssertEqual(snapshot.tasks.count, 1)
        XCTAssertEqual(snapshot.tasks[0].status, .verify)
        XCTAssertEqual(snapshot.tasks[0].worker, .security)
        XCTAssertEqual(snapshot.tasks[0].contract.allowedFiles, ["apps/macos/"])
        XCTAssertEqual(snapshot.tasks[0].updatedAt.timeIntervalSince1970, 1_784_448_991.125, accuracy: 0.001)
    }

    func testDecodesHealthAndVerificationEvidence() throws {
        let healthJSON = #"""
        {
          "status": "ok",
          "version": "0.1.0",
          "project_root": "/tmp/sample",
          "strict_sandbox": true,
          "mco_available": false,
          "ao_available": true
        }
        """#
        let health = try AgentSwarmJSON.decoder().decode(
            BackendHealth.self,
            from: Data(healthJSON.utf8)
        )
        XCTAssertTrue(health.isHealthy)
        XCTAssertEqual(health.strictSandbox, true)
        XCTAssertEqual(health.aoAvailable, true)

        let reportJSON = #"""
        {
          "task_id": "task-1",
          "passed": true,
          "evidence": [{
            "kind": "static_analysis",
            "passed": true,
            "command": "swift build",
            "exit_code": 0,
            "duration_ms": 42,
            "output": "Build complete"
          }]
        }
        """#
        let report = try AgentSwarmJSON.decoder().decode(
            VerificationReport.self,
            from: Data(reportJSON.utf8)
        )
        XCTAssertEqual(report.taskId, "task-1")
        XCTAssertEqual(report.evidence.first?.kind, .staticAnalysis)
        XCTAssertEqual(report.evidence.first?.exitCode, 0)
    }

    func testBoardAlwaysContainsSixVisibleStatesAndSortsDeterministically() {
        let low = makeTask(id: "low", status: .ready, priority: 1, updatedAt: Date(timeIntervalSince1970: 1))
        let newestHigh = makeTask(id: "new", status: .ready, priority: 5, updatedAt: Date(timeIntervalSince1970: 3))
        let oldestHigh = makeTask(id: "old", status: .ready, priority: 5, updatedAt: Date(timeIntervalSince1970: 2))

        let grouped = TaskBoard.grouped([low, newestHigh, oldestHigh])

        XCTAssertEqual(grouped.keys.count, 6)
        XCTAssertEqual(grouped[.ready]?.map(\.id), ["old", "new", "low"])
        XCTAssertEqual(grouped[.failed], [])
    }

    func testRejectsHiddenTaskState() {
        let json = #"""
        {
          "id":"x","title":"x","worker":"testing","status":"CANCELLED","priority":0,
          "dependencies":[],
          "contract":{"goal":"x","allowed_files":["src"],"forbidden_files":[],"time_budget_seconds":1,"token_budget":1,"expected_output":"x","validation_rules":[]},
          "attempts":0,"max_attempts":1,
          "created_at":"2026-07-19T00:00:00Z","updated_at":"2026-07-19T00:00:00Z","last_error":null
        }
        """#
        XCTAssertThrowsError(
            try AgentSwarmJSON.decoder().decode(SwarmTask.self, from: Data(json.utf8))
        )
    }

    func testBackendEndpointMustStayOnLoopbackHTTP() {
        XCTAssertTrue(BackendClient.isLoopback(URL(string: "http://127.0.0.1:18790")!))
        XCTAssertTrue(BackendClient.isLoopback(URL(string: "http://localhost:18790")!))
        XCTAssertTrue(BackendClient.isLoopback(URL(string: "http://[::1]:18790")!))
        XCTAssertFalse(BackendClient.isLoopback(URL(string: "https://localhost:18790")!))
        XCTAssertFalse(BackendClient.isLoopback(URL(string: "http://127.0.0.2:18790")!))
        XCTAssertFalse(BackendClient.isLoopback(URL(string: "http://example.com:18790")!))
    }

    func testDevOpsWorkerMatchesRustSnakeCaseEncoding() throws {
        let decoder = AgentSwarmJSON.decoder()
        XCTAssertEqual(
            try decoder.decode(WorkerKind.self, from: Data(#""dev_ops""#.utf8)),
            .devops
        )
        XCTAssertEqual(
            try decoder.decode(WorkerKind.self, from: Data(#""devops""#.utf8)),
            .devops
        )
    }

    func testSelectedProjectMustMatchBackendRoot() {
        let selected = URL(fileURLWithPath: "/tmp/agentswarm-project", isDirectory: true)
        XCTAssertTrue(
            ProjectIdentity.matches(
                selectedProject: selected,
                backendRoot: "/tmp/agentswarm-project"
            )
        )
        XCTAssertFalse(
            ProjectIdentity.matches(
                selectedProject: selected,
                backendRoot: "/tmp/a-different-project"
            )
        )
    }

    func testProjectBindingHeaderIsASCIIAndStableForUnicodePaths() {
        let project = URL(fileURLWithPath: "/tmp/AgentSwarm-工程", isDirectory: true)
        let first = ProjectIdentity.bindingHeader(for: project)
        let second = ProjectIdentity.bindingHeader(for: project)

        XCTAssertEqual(first, second)
        XCTAssertEqual(
            first,
            "sha256:0382f1134b21a69542ae578f8264a9a324e33f3f3f892ee87735f6a60b1ba9b3"
        )
        XCTAssertTrue(first.hasPrefix("sha256:"))
        XCTAssertEqual(first.count, 71)
        XCTAssertTrue(first.unicodeScalars.allSatisfy(\.isASCII))
    }

    func testDecodesRunSummary() throws {
        let json = #"{"processed":2,"completed":1,"failed":1,"project_complete":false}"#
        let summary = try AgentSwarmJSON.decoder().decode(
            RunSummary.self,
            from: Data(json.utf8)
        )
        XCTAssertEqual(summary.processed, 2)
        XCTAssertEqual(summary.completed, 1)
        XCTAssertEqual(summary.failed, 1)
        XCTAssertFalse(summary.projectComplete)
    }

    func testIndexedEvidenceKeepsDuplicateCommandsDistinct() {
        let duplicate = VerificationEvidence(
            kind: .tests,
            passed: true,
            command: "swift test",
            exitCode: 0,
            durationMs: 42,
            output: "passed"
        )
        let report = VerificationReport(
            taskId: "task-1",
            passed: true,
            evidence: [duplicate, duplicate]
        )

        XCTAssertEqual(report.indexedEvidence.map(\.id), [0, 1])
        XCTAssertEqual(report.indexedEvidence.map(\.evidence), [duplicate, duplicate])
    }

    private func makeTask(
        id: String,
        status: TaskStatus,
        priority: Int,
        updatedAt: Date
    ) -> SwarmTask {
        SwarmTask(
            id: id,
            title: id,
            worker: .testing,
            status: status,
            priority: priority,
            dependencies: [],
            contract: WorkerContract(
                goal: "test",
                allowedFiles: ["apps/macos"],
                forbiddenFiles: [],
                timeBudgetSeconds: 60,
                tokenBudget: 100,
                expectedOutput: "passing test",
                validationRules: ["swift test"]
            ),
            attempts: 0,
            maxAttempts: 2,
            createdAt: .distantPast,
            updatedAt: updatedAt,
            lastError: nil
        )
    }
}
