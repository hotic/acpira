import org.gradle.api.tasks.Exec

val sourceUnits = rootProject.tasks.register<Exec>("checkSourceUnits") {
    group = "verification"
    val repo = rootProject.layout.projectDirectory.dir("../..").asFile
    workingDir(repo)
    commandLine("node", repo.resolve("scripts/check-source-units.mjs"), rootProject.projectDir)
}

allprojects {
    tasks.configureEach {
        // Both KGP and AGP's built-in Kotlin name the JVM tasks compile*{Kotlin,Java,JavaWithJavac}.
        if (name.startsWith("compile") && (name.endsWith("Kotlin") || name.endsWith("Java") || name.endsWith("JavaWithJavac"))) {
            dependsOn(sourceUnits)
        }
    }
}
