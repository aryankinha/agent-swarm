import SwiftUI

struct SidebarView: View {
    @EnvironmentObject private var model: AppModel
    let selectProject: () -> Void

    var body: some View {
        VStack(spacing: 0) {
            projectHeader

            List(AppSection.allCases, selection: $model.section) { section in
                Label(section.title, systemImage: section.symbol)
                    .tag(section)
            }
            .listStyle(.sidebar)

            privacyFooter
        }
        .background(.bar)
    }

    private var projectHeader: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 10) {
                Image(systemName: "shippingbox.fill")
                    .font(.title3)
                    .foregroundStyle(.tint)
                    .frame(width: 30, height: 30)
                    .background(.tint.opacity(0.1), in: RoundedRectangle(cornerRadius: 8))

                VStack(alignment: .leading, spacing: 1) {
                    Text("AgentSwarm")
                        .font(.headline)
                    Text("Local engineering OS")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }

            Divider()

            if let projectURL = model.projectURL {
                VStack(alignment: .leading, spacing: 3) {
                    Text(projectURL.lastPathComponent)
                        .font(.subheadline.weight(.semibold))
                        .lineLimit(1)
                    Text(projectURL.deletingLastPathComponent().path)
                        .font(.caption2)
                        .foregroundStyle(.tertiary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                        .help(projectURL.path)
                }

                HStack(spacing: 8) {
                    Button("Change…", action: selectProject)
                        .buttonStyle(.link)
                    Button("Forget") { model.forgetProject() }
                        .buttonStyle(.link)
                        .foregroundStyle(.secondary)
                }
                .font(.caption)
            } else {
                Text("No project selected")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                Button("Choose Project…", action: selectProject)
                    .buttonStyle(.link)
                    .font(.caption)
            }
        }
        .padding(14)
    }

    private var privacyFooter: some View {
        VStack(alignment: .leading, spacing: 7) {
            Divider()
            Label("Loopback only", systemImage: "network.slash")
                .font(.caption.weight(.medium))
            Label("One scoped project", systemImage: "lock.shield")
                .font(.caption)
                .foregroundStyle(.secondary)
            Text("No project contents are stored in this app.")
                .font(.caption2)
                .foregroundStyle(.tertiary)
                .fixedSize(horizontal: false, vertical: true)
        }
        .padding(14)
    }
}
