import org.gradle.api.tasks.Exec
import org.gradle.api.tasks.PathSensitivity

val sourceUnits = rootProject.tasks.register<Exec>("checkSourceUnits") {
    group = "verification"
    val projectDir = rootProject.layout.projectDirectory
    val repo = projectDir.dir("../..").asFile
    val checker = repo.resolve("scripts/check-source-units.mjs")
    val stamp = rootProject.layout.buildDirectory.file("source-units.ok")
    workingDir(repo)
    commandLine("node", checker, projectDir.asFile)
    // Track inputs and a stamp output so unchanged compilations stay UP-TO-DATE under the configuration cache.
    inputs.file(checker).withPathSensitivity(PathSensitivity.RELATIVE)
    inputs.files(
        projectDir.asFileTree.matching {
            include("**/*.kt", "**/*.kts", "**/*.java", "**/*.sh", "**/*.py", "**/*.c", "**/*.cpp", "**/*.h", "**/*.hpp")
            exclude("**/build/**", "**/.gradle/**", "**/net/**", "**/engine/**", "**/node_modules/**")
        }
    ).withPathSensitivity(PathSensitivity.RELATIVE)
    outputs.file(stamp)
    doLast {
        val out = stamp.get().asFile
        out.parentFile.mkdirs()
        out.writeText("ok\n")
    }
}

allprojects {
    tasks.configureEach {
        // Both KGP and AGP's built-in Kotlin name the JVM tasks compile*{Kotlin,Java,JavaWithJavac}.
        if (name.startsWith("compile") && (name.endsWith("Kotlin") || name.endsWith("Java") || name.endsWith("JavaWithJavac"))) {
            dependsOn(sourceUnits)
        }
    }
}
