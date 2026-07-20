import AgentSwarmCore
import SwiftUI

struct TaskDetailView: View {
    let task: SwarmTask
    let verification: VerificationState

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                header

                if let error = task.lastError, !error.isEmpty {
                    failureCard(error)
                }

                verificationCard
                acceptanceCard
                contractCard
                scopeCard
                metadataCard
            }
            .padding(16)
        }
        .background(Color(nsColor: .windowBackgroundColor))
        .navigationTitle(task.title)
    }

    private var header: some View {
        VStack(alignment: .leading, spacing: 10) {
            StatusPill(status: task.status)
            Text(task.title)
                .font(.title2.weight(.semibold))
                .textSelection(.enabled)
            HStack(spacing: 8) {
                Label(task.worker.title, systemImage: "person.crop.circle")
                Text("•")
                Text("Priority \(task.priority)")
                Text("•")
                Text("Attempt \(task.attempts) of \(task.maxAttempts)")
            }
            .font(.caption)
            .foregroundStyle(.secondary)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func failureCard(_ error: String) -> some View {
        SectionCard(title: "Failure", symbol: "exclamationmark.octagon.fill") {
            Text(error)
                .font(.callout)
                .foregroundStyle(.red)
                .textSelection(.enabled)
        }
    }

    @ViewBuilder
    private var verificationCard: some View {
        SectionCard(title: "Verification evidence", symbol: "checkmark.shield") {
            switch verification {
            case .notRequested, .loading:
                HStack(spacing: 9) {
                    ProgressView()
                        .controlSize(.small)
                    Text("Loading evidence from the local backend…")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                }
            case .unavailable:
                VStack(alignment: .leading, spacing: 8) {
                    Label("No evidence published", systemImage: "minus.circle")
                        .font(.callout.weight(.medium))
                    Text("Declared validation rules are not proof of success. A gate is shown as passed only when the backend returns command, exit code, duration, and output evidence.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
            case let .failed(message):
                Label(message, systemImage: "exclamationmark.triangle")
                    .font(.callout)
                    .foregroundStyle(.red)
            case let .available(report):
                VStack(alignment: .leading, spacing: 10) {
                    Label(
                        report.passed ? "All required evidence passed" : "Verification did not pass",
                        systemImage: report.passed ? "checkmark.circle.fill" : "xmark.circle.fill"
                    )
                    .font(.callout.weight(.semibold))
                    .foregroundStyle(report.passed ? .green : .red)

                    ForEach(report.indexedEvidence) { item in
                        EvidenceRow(evidence: item.evidence)
                    }
                }
            }
        }
    }

    private var acceptanceCard: some View {
        SectionCard(title: "Acceptance contract", symbol: "scope") {
            VStack(alignment: .leading, spacing: 10) {
                DetailLabel("Expected output")
                Text(task.contract.expectedOutput)
                    .font(.callout)
                    .textSelection(.enabled)

                Divider()

                DetailLabel("Declared checks")
                if task.contract.validationRules.isEmpty {
                    Text("No validation rules declared")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                } else {
                    ForEach(task.contract.validationRules, id: \.self) { rule in
                        Label(rule, systemImage: "terminal")
                            .font(.caption.monospaced())
                            .textSelection(.enabled)
                    }
                }
            }
        }
    }

    private var contractCard: some View {
        SectionCard(title: "Worker goal", symbol: "target") {
            Text(task.contract.goal)
                .font(.callout)
                .textSelection(.enabled)
        }
    }

    private var scopeCard: some View {
        SectionCard(title: "Filesystem scope", symbol: "folder.badge.gearshape") {
            VStack(alignment: .leading, spacing: 10) {
                ScopeList(
                    title: "Allowed",
                    symbol: "checkmark.circle",
                    color: .green,
                    paths: task.contract.allowedFiles
                )
                ScopeList(
                    title: "Forbidden",
                    symbol: "nosign",
                    color: .red,
                    paths: task.contract.forbiddenFiles
                )
            }
        }
    }

    private var metadataCard: some View {
        SectionCard(title: "Execution limits", symbol: "gauge.with.dots.needle.50percent") {
            VStack(alignment: .leading, spacing: 8) {
                LabeledContent("Time budget", value: duration(task.contract.timeBudgetSeconds))
                LabeledContent("Token budget", value: task.contract.tokenBudget.formatted())
                LabeledContent("Updated") {
                    Text(task.updatedAt, format: .dateTime.year().month().day().hour().minute().second())
                }
                if !task.dependencies.isEmpty {
                    LabeledContent("Dependencies", value: "\(task.dependencies.count)")
                    ForEach(task.dependencies, id: \.self) { dependency in
                        Text(dependency)
                            .font(.caption.monospaced())
                            .foregroundStyle(.secondary)
                            .textSelection(.enabled)
                    }
                }
                Text(task.id)
                    .font(.caption2.monospaced())
                    .foregroundStyle(.tertiary)
                    .textSelection(.enabled)
            }
            .font(.caption)
        }
    }

    private func duration(_ seconds: UInt64) -> String {
        let minutes = seconds / 60
        let remainder = seconds % 60
        if minutes == 0 { return "\(seconds)s" }
        if remainder == 0 { return "\(minutes)m" }
        return "\(minutes)m \(remainder)s"
    }
}

private struct DetailLabel: View {
    let text: String

    init(_ text: String) {
        self.text = text
    }

    var body: some View {
        Text(text.uppercased())
            .font(.caption2.weight(.semibold))
            .foregroundStyle(.secondary)
    }
}

private struct ScopeList: View {
    let title: String
    let symbol: String
    let color: Color
    let paths: [String]

    var body: some View {
        VStack(alignment: .leading, spacing: 5) {
            Label(title, systemImage: symbol)
                .font(.caption.weight(.semibold))
                .foregroundStyle(color)
            if paths.isEmpty {
                Text("None")
                    .font(.caption)
                    .foregroundStyle(.tertiary)
            } else {
                ForEach(paths, id: \.self) { path in
                    Text(path)
                        .font(.caption.monospaced())
                        .textSelection(.enabled)
                }
            }
        }
    }
}

private struct EvidenceRow: View {
    let evidence: VerificationEvidence

    var body: some View {
        DisclosureGroup {
            VStack(alignment: .leading, spacing: 8) {
                Text(evidence.command)
                    .font(.caption.monospaced())
                    .textSelection(.enabled)

                HStack(spacing: 12) {
                    Text("Exit \(evidence.exitCode.map(String.init) ?? "—")")
                    Text("\(evidence.durationMs) ms")
                }
                .font(.caption2.monospacedDigit())
                .foregroundStyle(.secondary)

                if !evidence.output.isEmpty {
                    ScrollView(.horizontal) {
                        Text(evidence.output)
                            .font(.caption2.monospaced())
                            .textSelection(.enabled)
                    }
                    .padding(8)
                    .background(.black.opacity(0.06), in: RoundedRectangle(cornerRadius: 6))
                }
            }
            .padding(.top, 7)
        } label: {
            HStack {
                Label(
                    evidence.kind.title,
                    systemImage: evidence.passed ? "checkmark.circle.fill" : "xmark.circle.fill"
                )
                .foregroundStyle(evidence.passed ? .green : .red)
                Spacer()
                Text(evidence.durationMs, format: .number)
                    .monospacedDigit()
                Text("ms")
            }
            .font(.caption)
        }
        .padding(9)
        .background(.quaternary.opacity(0.6), in: RoundedRectangle(cornerRadius: 7))
    }
}
