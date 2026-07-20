import AgentSwarmCore
import SwiftUI

struct TaskBoardView: View {
    let tasks: [SwarmTask]
    @Binding var selection: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            boardHeader
                .padding(.horizontal, 20)
                .padding(.vertical, 16)

            Divider()

            ScrollView(.horizontal) {
                HStack(alignment: .top, spacing: 12) {
                    let groups = TaskBoard.grouped(tasks)
                    ForEach(TaskStatus.allCases) { status in
                        TaskColumn(
                            status: status,
                            tasks: groups[status] ?? [],
                            selection: $selection
                        )
                    }
                }
                .padding(16)
            }
            .scrollIndicators(.visible)
            .background(Color(nsColor: .windowBackgroundColor))
        }
        .navigationTitle("Task board")
    }

    private var boardHeader: some View {
        HStack(alignment: .firstTextBaseline) {
            VStack(alignment: .leading, spacing: 3) {
                Text("Task board")
                    .font(.title2.weight(.semibold))
                Text("All lifecycle states are visible. The backend owns every transition.")
                    .font(.callout)
                    .foregroundStyle(.secondary)
            }

            Spacer()

            Text("\(tasks.count) \(tasks.count == 1 ? "task" : "tasks")")
                .font(.callout.monospacedDigit())
                .foregroundStyle(.secondary)
        }
    }
}

private struct TaskColumn: View {
    let status: TaskStatus
    let tasks: [SwarmTask]
    @Binding var selection: String?

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 8) {
                Image(systemName: status.symbol)
                    .foregroundStyle(status.color)
                Text(status.title)
                    .font(.subheadline.weight(.semibold))
                Spacer()
                Text(tasks.count, format: .number)
                    .font(.caption.monospacedDigit())
                    .foregroundStyle(.secondary)
                    .padding(.horizontal, 7)
                    .padding(.vertical, 3)
                    .background(.quaternary, in: Capsule())
            }
            .padding(12)

            Divider()

            ScrollView(.vertical) {
                LazyVStack(spacing: 9) {
                    if tasks.isEmpty {
                        VStack(spacing: 8) {
                            Image(systemName: "tray")
                                .foregroundStyle(.tertiary)
                            Text("No tasks")
                                .font(.caption)
                                .foregroundStyle(.tertiary)
                        }
                        .frame(maxWidth: .infinity)
                        .padding(.vertical, 34)
                    } else {
                        ForEach(tasks) { task in
                            TaskCard(task: task, isSelected: selection == task.id) {
                                selection = task.id
                            }
                        }
                    }
                }
                .padding(9)
            }
        }
        .frame(width: 252, height: 590)
        .background(Color(nsColor: .underPageBackgroundColor), in: RoundedRectangle(cornerRadius: 11))
        .overlay {
            RoundedRectangle(cornerRadius: 11)
                .stroke(Color(nsColor: .separatorColor).opacity(0.7), lineWidth: 0.5)
        }
    }
}

private struct TaskCard: View {
    let task: SwarmTask
    let isSelected: Bool
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            VStack(alignment: .leading, spacing: 9) {
                Text(task.title)
                    .font(.subheadline.weight(.medium))
                    .foregroundStyle(.primary)
                    .multilineTextAlignment(.leading)
                    .lineLimit(3)

                HStack(spacing: 6) {
                    Text(task.worker.title)
                    Spacer()
                    Text("P\(task.priority)")
                        .monospacedDigit()
                }
                .font(.caption)
                .foregroundStyle(.secondary)

                HStack(spacing: 5) {
                    Image(systemName: "arrow.trianglehead.2.clockwise.rotate.90")
                    Text("\(task.attempts)/\(task.maxAttempts) attempts")
                    Spacer()
                    Text(task.updatedAt, style: .relative)
                }
                .font(.caption2)
                .foregroundStyle(.tertiary)

                if let lastError = task.lastError, !lastError.isEmpty {
                    Label(lastError, systemImage: "exclamationmark.triangle.fill")
                        .font(.caption2)
                        .foregroundStyle(.red)
                        .lineLimit(2)
                }
            }
            .padding(11)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(
                isSelected ? Color.accentColor.opacity(0.1) : Color(nsColor: .controlBackgroundColor),
                in: RoundedRectangle(cornerRadius: 9)
            )
            .overlay {
                RoundedRectangle(cornerRadius: 9)
                    .stroke(
                        isSelected ? Color.accentColor.opacity(0.75) : Color(nsColor: .separatorColor).opacity(0.55),
                        lineWidth: isSelected ? 1.5 : 0.5
                    )
            }
        }
        .buttonStyle(.plain)
        .accessibilityLabel("\(task.title), \(task.status.title), \(task.worker.title)")
    }
}
