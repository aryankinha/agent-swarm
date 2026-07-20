import AgentSwarmCore
import SwiftUI

extension TaskStatus {
    var color: Color {
        switch self {
        case .todo: .secondary
        case .ready: .blue
        case .running: .indigo
        case .verify: .orange
        case .done: .green
        case .failed: .red
        }
    }

    var symbol: String {
        switch self {
        case .todo: "circle"
        case .ready: "circle.dashed"
        case .running: "play.circle.fill"
        case .verify: "checkmark.shield"
        case .done: "checkmark.circle.fill"
        case .failed: "xmark.octagon.fill"
        }
    }
}

struct StatusPill: View {
    let status: TaskStatus

    var body: some View {
        Label(status.title, systemImage: status.symbol)
            .font(.caption.weight(.semibold))
            .foregroundStyle(status.color)
            .padding(.horizontal, 8)
            .padding(.vertical, 4)
            .background(status.color.opacity(0.1), in: Capsule())
    }
}

struct SectionCard<Content: View>: View {
    let title: String
    let symbol: String
    @ViewBuilder let content: Content

    init(title: String, symbol: String, @ViewBuilder content: () -> Content) {
        self.title = title
        self.symbol = symbol
        self.content = content()
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Label(title, systemImage: symbol)
                .font(.headline)
            content
        }
        .padding(14)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color(nsColor: .controlBackgroundColor), in: RoundedRectangle(cornerRadius: 10))
        .overlay {
            RoundedRectangle(cornerRadius: 10)
                .stroke(.separator.opacity(0.65), lineWidth: 0.5)
        }
    }
}
