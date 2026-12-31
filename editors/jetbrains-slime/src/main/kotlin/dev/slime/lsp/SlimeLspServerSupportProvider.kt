package dev.slime.lsp

import com.intellij.execution.configurations.GeneralCommandLine
import com.intellij.openapi.fileTypes.LanguageFileType
import com.intellij.openapi.project.Project
import com.intellij.openapi.vfs.VirtualFile
import com.intellij.platform.lsp.api.LspServerSupportProvider
import com.intellij.platform.lsp.api.ProjectWideLspServerDescriptor
import javax.swing.Icon

object SlimeLanguage : com.intellij.lang.Language("Slime")

class SlimeFileType : LanguageFileType(SlimeLanguage) {
    override fun getName(): String = "Slime"
    override fun getDescription(): String = "Slime source file"
    override fun getDefaultExtension(): String = "slime"
    override fun getIcon(): Icon? = null
}

class SlimeLspServerSupportProvider : LspServerSupportProvider {
    override fun fileOpened(
        project: Project,
        file: VirtualFile,
        serverStarter: LspServerSupportProvider.LspServerStarter,
    ) {
        if (file.extension == "slime") {
            serverStarter.ensureServerStarted(SlimeLspServerDescriptor(project))
        }
    }
}

private class SlimeLspServerDescriptor(project: Project) :
    ProjectWideLspServerDescriptor(project, "Slime") {
    override fun isSupportedFile(file: VirtualFile): Boolean = file.extension == "slime"

    override fun createCommandLine(): GeneralCommandLine =
        GeneralCommandLine("slime", "lsp")

    override fun createLsp4jClient(
        handler: com.intellij.platform.lsp.api.LspServerNotificationsHandler,
    ) = super.createLsp4jClient(handler)
}
