import AgentSwarmCore
import SwiftUI

struct MemoryView: View {
    let snapshot: ProjectSnapshot

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                VStack(alignment: .leading, spacing: 4) {
                    Text("Memory & vision")
                        .font(.title2.weight(.semibold))
                    Text("Project-owned Markdown is shown read-only. SQLite remains the task-state source of truth.")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                }

                MemoryDocument(
                    title: "Project vision",
                    symbol: "scope",
                    text: snapshot.vision,
                    emptyMessage: "No vision has been recorded yet."
                )
                MemoryDocument(
                    title: "Current sprint",
                    symbol: "figure.run",
                    text: snapshot.currentSprint,
                    emptyMessage: "No current sprint has been recorded yet."
                )
                MemoryDocument(
                    title: "Architecture",
                    symbol: "point.3.connected.trianglepath.dotted",
                    text: snapshot.architecture,
                    emptyMessage: "No architecture memory has been recorded yet."
                )

                Label(
                    "Memory stays under .project-ai in this project; this app does not create a global vault.",
                    systemImage: "externaldrive.badge.checkmark"
                )
                .font(.caption)
                .foregroundStyle(.secondary)
                .padding(.vertical, 4)
            }
            .padding(20)
            .frame(maxWidth: 820, alignment: .leading)
            .frame(maxWidth: .infinity, alignment: .center)
        }
        .background(Color(nsColor: .windowBackgroundColor))
        .navigationTitle("Memory & vision")
    }
}

private struct MemoryDocument: View {
    let title: String
    let symbol: String
    let text: String
    let emptyMessage: String

    var body: some View {
        SectionCard(title: title, symbol: symbol) {
            if text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                Text(emptyMessage)
                    .font(.callout)
                    .foregroundStyle(.secondary)
            } else {
                Text(text)
                    .font(.body)
                    .lineSpacing(3)
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
    }
}

struct ProjectSecurityView: View {
    let projectURL: URL?
    let health: BackendHealth?

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                VStack(alignment: .leading, spacing: 4) {
                    Image(systemName: "lock.shield.fill")
                        .font(.title2)
                        .foregroundStyle(.green)
                    Text("Privacy boundary")
                        .font(.title3.weight(.semibold))
                    Text("The control surface accepts HTTP only on this Mac's loopback interface.")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                }

                SectionCard(title: "Selected scope", symbol: "folder.badge.gearshape") {
                    if let projectURL {
                        Text(projectURL.path)
                            .font(.caption.monospaced())
                            .textSelection(.enabled)
                        Label("Security-scoped bookmark", systemImage: "key.horizontal")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    } else {
                        Text("No folder selected")
                            .foregroundStyle(.secondary)
                    }
                }

                SectionCard(title: "Local backend", symbol: "server.rack") {
                    VStack(alignment: .leading, spacing: 9) {
                        LabeledContent("Address", value: "127.0.0.1:18790")
                        SecurityValue(
                            label: "Strict sandbox",
                            value: health?.strictSandbox,
                            trueLabel: "Enabled",
                            falseLabel: "Disabled"
                        )
                        if let backendRoot = health?.projectRoot {
                            LabeledContent("Backend project") {
                                Text(backendRoot)
                                    .lineLimit(2)
                                    .truncationMode(.middle)
                                    .textSelection(.enabled)
                            }
                            .font(.caption)

                            if let projectURL, backendRoot != projectURL.path {
                                Label(
                                    "The backend project does not match the selected folder.",
                                    systemImage: "exclamationmark.triangle.fill"
                                )
                                .font(.caption)
                                .foregroundStyle(.orange)
                            }
                        }
                    }
                    .font(.caption)
                }

                SectionCard(title: "Local integrations", symbol: "wrench.and.screwdriver") {
                    VStack(alignment: .leading, spacing: 8) {
                        SecurityValue(
                            label: "MCO adapter",
                            value: health?.mcoAvailable,
                            trueLabel: "Available",
                            falseLabel: "Unavailable"
                        )
                        SecurityValue(
                            label: "Agent Orchestrator",
                            value: health?.aoAvailable,
                            trueLabel: "Available",
                            falseLabel: "Unavailable"
                        )
                    }
                    .font(.caption)
                }

                Text("A healthy badge reports backend claims; signed App Sandbox canary tests are still required before treating process isolation as proven.")
                    .font(.caption2)
                    .foregroundStyle(.tertiary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            .padding(16)
        }
        .background(Color(nsColor: .windowBackgroundColor))
        .navigationTitle("Privacy boundary")
    }
}

private struct SecurityValue: View {
    let label: String
    let value: Bool?
    let trueLabel: String
    let falseLabel: String

    var body: some View {
        LabeledContent(label) {
            Label(valueLabel, systemImage: symbol)
                .foregroundStyle(color)
        }
    }

    private var valueLabel: String {
        switch value {
        case true: trueLabel
        case false: falseLabel
        case nil: "Unknown"
        }
    }

    private var symbol: String {
        switch value {
        case true: "checkmark.circle.fill"
        case false: "xmark.circle.fill"
        case nil: "questionmark.circle"
        }
    }

    private var color: Color {
        switch value {
        case true: .green
        case false: .red
        case nil: .secondary
        }
    }
}
