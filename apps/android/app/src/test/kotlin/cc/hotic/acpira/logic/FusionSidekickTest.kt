package cc.hotic.acpira.logic

import cc.hotic.acpira.model.ConfigControl
import cc.hotic.acpira.model.ModelShapes
import cc.hotic.acpira.model.SessionControls
import cc.hotic.acpira.model.SessionOption
import cc.hotic.acpira.model.WireJson
import org.junit.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue

/**
 * Fusion pairs and the built-in agent's sidekick in logic/ModelCatalog.kt and logic/TurnEdit.kt. Mirrors the apps/ios
 * LogicTests (ModelCatalogTests' fusion cases), ComposerTests (fusion choices, the sidekick split) and TurnActionTests
 * (a sidekick picked in a draft)
 */
class FusionSidekickTest {
  private fun options(vararg pairs: Pair<String, String>) = pairs.map { SessionOption(it.first, it.second) }

  /** Real Fusion samples from Devin: Fast is one pair-level switch, marked on whichever side supports it */
  private val devinFusion = options(
    "fusion-claude-fable-5-1-high-sidekick-swe-2-medium" to "Fusion (Claude Fable 5.1 High + SWE-2 Medium)",
    "fusion-claude-fable-5-1-high-sidekick-gpt-5-6-luna-high" to "Fusion (Claude Fable 5.1 High + GPT-5.6 Luna High Thinking)",
    "fusion-claude-fable-5-1-high-fast-sidekick-gpt-5-6-luna-high-priority" to "Fusion (Claude Fable 5.1 High + GPT-5.6 Luna High Thinking Fast)",
    "fusion-claude-fable-5-1-max-sidekick-swe-2-high" to "Fusion (Claude Fable 5.1 Max + SWE-2 High)",
    "fusion-gpt-6-astra-high-sidekick-swe-2-medium" to "Fusion (GPT-6 Astra High Thinking + SWE-2 Medium)",
    "fusion-gpt-6-astra-high-fast-sidekick-swe-2-medium" to "Fusion (GPT-6 Astra High Thinking Fast + SWE-2 Medium)",
    "fusion-gpt-6-astra-high-sidekick-gpt-5-6-luna-high" to "Fusion (GPT-6 Astra High Thinking + GPT-5.6 Luna High Thinking)",
    "fusion-gpt-6-astra-high-fast-sidekick-gpt-5-6-luna-high-priority" to "Fusion (GPT-6 Astra High Thinking Fast + GPT-5.6 Luna High Thinking Fast)",
    "fusion-gpt-6-astra-low-sidekick-swe-2-medium" to "Fusion (GPT-6 Astra Low Thinking + SWE-2 Medium)",
    "fusion-claude-opus-5-medium-sidekick-glm-5-2-high" to "Fusion (Claude Opus 5 Medium + GLM-5.2 High)",
  )

  private val composerFusion = options(
    "plain" to "GPT-6 Astra High Thinking",
    "gpt-low-swe" to "Fusion (GPT-6 Astra Low Thinking + SWE-2 Medium)",
    "gpt-high-swe" to "Fusion (GPT-6 Astra High Thinking + SWE-2 Medium)",
    "gpt-high-luna" to "Fusion (GPT-6 Astra High Thinking + GPT-5.6 Luna High Thinking)",
    "gpt-high-luna-fast" to "Fusion (GPT-6 Astra High Thinking Fast + GPT-5.6 Luna High Thinking Fast)",
    "opus-medium-glm" to "Fusion (Claude Opus 5 Medium + GLM-5.2 High)",
  )

  private fun choices(controls: List<ConfigControl>, set: (String, String) -> Unit = { _, _ -> }) =
    ModelChoices(SessionControls(options = controls), { null }, "Standard", onSetConfig = set)

  private fun fusionChoices(value: String, set: (String, String) -> Unit = { _, _ -> }) =
    choices(listOf(ConfigControl("model", "Model", "model", options = composerFusion, value = value)), set)

  private fun control(json: String) = WireJson.decodeFromString(ConfigControl.serializer(), json)

  @Test fun fusionPairsCollapseIntoOneFamily() {
    val f = ModelCatalog.group(devinFusion) { null }
    assertEquals(1, f.size)
    assertTrue(f[0].name == "Fusion" && f[0].brand == "devin" && f[0].hasFast)
    assertEquals(listOf("Low", "Medium", "High", "Max"), f[0].efforts)
    assertEquals(listOf("Claude Fable 5.1", "GPT-6 Astra", "Claude Opus 5"), f[0].fusion?.leads)
    assertEquals(listOf("SWE-2 Medium", "GPT-5.6 Luna High", "SWE-2 High", "GLM-5.2 High"), f[0].fusion?.sidekicks)
    assertEquals(devinFusion.take(4).map { it.id }, f[0].variants.take(4).map { it.id })
  }

  @Test fun findFusionVariantFallsBackStepByStep() {
    val f = ModelCatalog.group(devinFusion) { null }[0]
    fun find(lead: String, effort: String, sidekick: String?, fast: Boolean) = ModelCatalog.findFusionVariant(f, lead, effort, sidekick, fast)?.id
    assertEquals("fusion-gpt-6-astra-high-fast-sidekick-gpt-5-6-luna-high-priority", find("GPT-6 Astra", "High", "GPT-5.6 Luna High", true))
    assertEquals("fusion-claude-fable-5-1-high-sidekick-swe-2-medium", find("Claude Fable 5.1", "High", "SWE-2 Medium", true))
    assertEquals("fusion-gpt-6-astra-high-sidekick-swe-2-medium", find("GPT-6 Astra", "High", "SWE-2 High", false))
    assertEquals("fusion-claude-opus-5-medium-sidekick-glm-5-2-high", find("Claude Opus 5", "High", "SWE-2 Medium", false))
    assertEquals("fusion-claude-fable-5-1-max-sidekick-swe-2-high", find("SWE-2", "Max", null, false))
    val pair = f.variants.first { it.id == "fusion-claude-fable-5-1-high-fast-sidekick-gpt-5-6-luna-high-priority" }
    assertEquals("Claude Fable 5.1 High + GPT-5.6 Luna High Fast", ModelCatalog.fusionLabel(pair))
  }

  @Test fun fusionPicksKeepThePairAndResolveOnlyOfferedCombinations() {
    val sets = mutableListOf<String>()
    val c = fusionChoices("gpt-high-luna") { id, v -> sets += "$id=$v" }
    assertEquals(listOf("GPT-6 Astra", "Claude Opus 5"), c.fusion?.leads)
    assertEquals(listOf("SWE-2 Medium", "GPT-5.6 Luna High", "GLM-5.2 High"), c.fusion?.sidekicks)
    assertTrue(c.offersSidekick("SWE-2 Medium") && !c.offersSidekick("GLM-5.2 High"))
    c.pickFusion(sidekick = "SWE-2 Medium")
    c.pickFusion(lead = "Claude Opus 5")
    assertEquals(listOf("model=gpt-high-swe", "model=opus-medium-glm"), sets)
    assertFalse(fusionChoices("gpt-low-swe").offersSidekick("GPT-5.6 Luna High"))
    assertNull(fusionChoices("plain").fusion)
  }

  @Test fun fusionEmbeddedEffortAndFastChangeTheModelNotTheNativeControls() {
    val sets = mutableListOf<String>()
    val c = fusionChoices("gpt-high-luna") { id, v -> sets += "$id=$v" }
    assertTrue(c.hasEffort)
    assertEquals(listOf("Low", "High"), c.effort?.levels?.map { it.first })
    assertEquals("High", c.effort?.value)
    c.fast?.set(true)
    c.effort?.pick("Low")
    assertEquals(listOf("model=gpt-high-luna-fast", "model=gpt-low-swe"), sets)
    // No Fast for this exact pair: never jump to a different sidekick just to enable it
    assertNull(fusionChoices("gpt-high-swe").fast)
    assertFalse(fusionChoices("opus-medium-glm").hasEffort)
  }

  @Test fun modernFusionKeepsNativeReasoningAndSpeedIndependentOfThePair() {
    val sets = mutableListOf<String>()
    val model = ConfigControl("model", "Model", "model", options = composerFusion.filter { it.id in setOf("gpt-high-swe", "gpt-high-luna") }, value = "gpt-high-luna")
    val thought = ConfigControl("thought_level", "Thinking", "thought_level", options = options("low" to "Low", "high" to "High"), value = "high")
    val speed = ConfigControl("speed", "Speed", "model_config", options = options("standard" to "Standard", "fast" to "Fast"), value = "standard")
    val c = choices(listOf(model, thought, speed)) { id, v -> sets += "$id=$v" }
    assertEquals(listOf("low", "high"), c.effort?.levels?.map { it.first })
    c.effort?.pick("low")
    c.fast?.set(true)
    c.pickFusion(sidekick = "SWE-2 Medium")
    assertEquals(listOf("thought_level=low", "speed=fast", "model=gpt-high-swe"), sets)
    val fastOnly = choices(listOf(model, speed))
    assertTrue(!fastOnly.hasEffort && fastOnly.fast?.disabled == false)
  }

  @Test fun switchingIntoFusionKeepsTheLeadAndLeavingKeepsItsEffort() {
    val sets = mutableListOf<String>()
    val plain = fusionChoices("plain") { id, v -> sets += "$id=$v" }
    plain.pickFamily(plain.families.first { it.fusion != null })
    val fusion = fusionChoices("gpt-high-luna") { id, v -> sets += "$id=$v" }
    fusion.pickFamily(fusion.families.first { it.fusion == null })
    assertEquals(listOf("model=gpt-high-swe", "model=plain"), sets)
  }

  @Test fun theSidekickHasItsOwnPlace() {
    val sidekick = control("""{"id":"sidekick","name":"Sidekick","category":"_sidekick","value":"none","options":[{"id":"none","name":"None"},{"id":"gpt-6","name":"GPT-6"}]}""")
    val level = control("""{"id":"sidekick_effort","name":"Sidekick effort","category":"_sidekick_effort","value":"high","options":[{"id":"low","name":"low"},{"id":"high","name":"high"}]}""")
    val split = ComposerControls.split(listOf(sidekick, level)) { null }
    assertEquals(listOf("sidekick"), split.sidekick.map { it.id })
    assertEquals(listOf("sidekick_effort"), split.sidekickEffort.map { it.id })
    assertTrue(split.reasoning.isEmpty() && split.models.isEmpty())
    val c = choices(listOf(sidekick, level))
    assertEquals(ComposerControls.noSidekick, c.sidekick?.value)
    assertEquals("sidekick_effort", c.sidekickEffort?.id)
    assertNull(c.sidekickPicked)
    // The sidekick's level is never the lead's
    assertNull(c.effort)
  }

  @Test fun aSidekickPickedInADraftBringsItsModelsLevels() {
    val controls = SessionControls(
      options = listOf(
        control("""{"id":"model","name":"Model","category":"model","value":"a/sol","options":[{"id":"a/sol","name":"Sol"},{"id":"a/terra","name":"Terra"}]}"""),
        control("""{"id":"sidekick","name":"Sidekick","category":"_sidekick","value":"none","options":[{"id":"none","name":"None"},{"id":"a/sol","name":"Sol"},{"id":"a/terra","name":"Terra"}]}"""),
        control("""{"id":"approval","name":"Approval","category":"_permission_mode","value":"ask","options":[{"id":"ask","name":"Ask"},{"id":"full","name":"Full"}]}"""),
      ),
    )
    val effort = control("""{"id":"effort","name":"Effort","category":"thought_level","options":[{"id":"low","name":"Low"},{"id":"xhigh","name":"XHigh"}],"value":"xhigh"}""")
    val shapes: ModelShapes = mapOf("a/terra" to listOf(effort))
    // Nothing answers a draft's pick: the level select comes from the picked model's shape, next to the sidekick
    val picked = editTurnConfig(controls, controls, "sidekick", "a/terra", shapes)
    assertEquals(listOf("model", "sidekick", "sidekick_effort", "approval"), picked.options.map { it.id })
    assertEquals("xhigh", picked.options[2].value)
    assertEquals(listOf("low", "xhigh"), picked.options[2].options.map { it.id })
    // A level picked meanwhile holds while the next model offers it; none, or a model never seen, drops the select
    val low = editTurnConfig(picked, picked, "sidekick_effort", "low", shapes)
    assertEquals("low", editTurnConfig(low, low, "sidekick", "a/terra", shapes).options[2].value)
    assertEquals(listOf("model", "sidekick", "approval"), editTurnConfig(low, low, "sidekick", "none", shapes).options.map { it.id })
    assertEquals(listOf("model", "sidekick", "approval"), editTurnConfig(low, low, "sidekick", "a/sol", shapes).options.map { it.id })
    // The host's select for another CLI's session goes by its own id, and so does the level select made beside it
    val host = controls.copy(options = controls.options.map { if (it.id == "sidekick") it.copy(id = "host_sidekick") else it })
    assertEquals(
      listOf("model", "host_sidekick", "host_sidekick_effort", "approval"),
      editTurnConfig(host, host, "host_sidekick", "a/terra", shapes).options.map { it.id },
    )
  }

  @Test fun fastModeSuffixMergesOnBothLeadAndSidekick() {
    val lead = ConfigControl("model", "Model", "model", options = options("opus-5-5" to "Opus 5.5", "opus-5-5-fast" to "Opus 5.5 Fast Mode"), value = "opus-5-5")
    val sk = control("""{"id":"host_sidekick","name":"Sidekick","category":"_sidekick","value":"droid/opus-5-5-fast","options":[{"id":"none","name":"None"},{"id":"droid/opus-5-5","name":"Opus 5.5","description":"Factory","group":{"id":"droid","name":"Factory"}},{"id":"droid/opus-5-5-fast","name":"Opus 5.5 Fast Mode","description":"Factory","group":{"id":"droid","name":"Factory"}}]}""")
    val fams = ComposerControls.sidekickFamilies(sk.options, { null }, "droid")
    assertEquals(listOf("Opus 5.5"), fams.map { it.name })
    assertTrue(fams[0].hasFast)
    val sets = mutableListOf<String>()
    val c = choices(listOf(lead, sk)) { id, v -> sets += "$id=$v" }
    assertEquals(listOf("Opus 5.5"), c.families.map { it.name })
    assertEquals(false, c.fast?.on)
    c.fast?.set(true)
    assertEquals("Opus 5.5", c.sidekickCur?.name)
    assertEquals(true, c.sidekickFast?.on)
    c.sidekickFast?.set(false)
    assertEquals(listOf("model=opus-5-5-fast", "host_sidekick=droid/opus-5-5"), sets)

    // Plan executor chip puts native reasoning effort before embedded Fast Mode
    val effort = ConfigControl("reasoning_effort", "Reasoning", "thought_level", options = options("low" to "Low", "medium" to "Medium"), value = "medium")
    val plan = PlanExecutor(SessionControls(options = listOf(lead.copy(value = "opus-5-5-fast"), effort)), null) { null }
    assertEquals("Medium Fast", plan.meta)
  }

  @Test fun nativeSpeedKeepsAllOfferedTiersAndTheirWireIds() {
    val lead = ConfigControl("fast", "Fast", "model_config", options = options("standard" to "Off", "fast" to "Fast", "ultrafast" to "Ultra Fast"), value = "standard")
    val sidekick = lead.copy(id = "host_sidekick_fast", category = "_sidekick_fast", value = "ultrafast")
    val controls = SessionControls(options = listOf(lead, sidekick))
    val c = choices(controls.options)
    assertNull(c.fast)
    assertEquals(lead, c.speed)
    assertEquals(sidekick, c.sidekickSpeed)
    for (option in lead.options) {
      val draft = editTurnConfig(controls, controls, lead.id, option.id, null)
      assertEquals(option.id, choices(draft.options).speed?.value)
      assertEquals(option.id, captureTurnSettings(draft).config[lead.id])
    }
    val alias = lead.copy(options = options("off" to "Off", "priority" to "Fast"), value = "off")
    val sets = mutableListOf<String>()
    choices(listOf(alias)) { _, value -> sets += value }.fast?.set(true)
    choices(listOf(alias.copy(value = "priority"))) { _, value -> sets += value }.fast?.set(false)
    assertEquals(listOf("priority", "off"), sets)
    assertFalse(ComposerControls.isFast(lead.copy(options = lead.options + SessionOption("custom", "Custom"))))
  }

  @Test fun ultraFastMergesAndSpeedJoinsModelConfigAndAgentJoinsLeftControls() {
    val ultra = ModelCatalog.parse("GPT-6.2 Sol Ultra Fast")
    assertEquals("GPT-6.2 Sol", ultra.family)
    assertEquals(false, ultra.fast)
    assertEquals(true, ultra.ultraFast)
    val depFast = ModelCatalog.parse("Opus 4.8 Fast Mode [Deprecated]")
    assertEquals("Opus 4.8", depFast.family)
    assertTrue(depFast.fast && depFast.deprecated)
    assertEquals("Nemotron 3 Ultra", ModelCatalog.parse("Nemotron 3 Ultra").family)
    assertTrue(ModelCatalog.parse("K2.7 Coding Highspeed").fast)
    assertTrue(ModelCatalog.parse("MiMo V2.5 Pro UltraSpeed").ultraFast)
    assertTrue(ModelCatalog.parse("claude-opus-5.5-fast").fast)

    val sol = ConfigControl(
      "model", "Model", "model",
      options = options("gpt-6.2-sol" to "GPT-6.2 Sol", "gpt-6.2-sol-fast" to "GPT-6.2 Sol Fast Mode", "gpt-6.2-sol-ultrafast" to "GPT-6.2 Sol Ultra Fast"),
      value = "gpt-6.2-sol-ultrafast",
    )
    val solChoices = choices(listOf(sol))
    assertEquals(listOf("GPT-6.2 Sol"), solChoices.families.map { it.name })
    assertNull(solChoices.fast)
    assertEquals(listOf("gpt-6.2-sol", "gpt-6.2-sol-fast", "gpt-6.2-sol-ultrafast"), solChoices.speed?.options?.map { it.id })
    assertEquals(ComposerControls.SpeedTier.UltraFast, solChoices.speed?.let(ComposerControls::speedTier))
    assertEquals(true, solChoices.speed?.let(ComposerControls::fastOn))

    val speedFams = ModelCatalog.group(options(
      "kimi-code/kimi-for-coding" to "K2.7 Coding",
      "kimi-code/kimi-for-coding-highspeed" to "K2.7 Coding Highspeed",
      "mimo-v2.5-pro" to "MiMo V2.5 Pro",
      "mimo-v2.5-pro-ultraspeed" to "MiMo V2.5 Pro UltraSpeed",
    )) { null }
    assertEquals(listOf("K2.7 Coding", "MiMo V2.5 Pro"), ModelVisibility.filter(speedFams, "fast").map { it.name })
    assertEquals(listOf("MiMo V2.5 Pro"), ModelVisibility.filter(speedFams, "ultra fast").map { it.name })

    assertEquals(Triple("SWE-2.1", "", true), ModelCatalog.parse("SWE-2.1 Priority").let { Triple(it.family, it.effort, it.priority) })
    assertEquals(Triple("SWE-2", "Medium", true), ModelCatalog.parse("SWE-2 Medium Priority").let { Triple(it.family, it.effort, it.priority) })
    assertEquals(Triple("SWE-2 Flash", "Medium", true), ModelCatalog.parse("SWE-2 Flash Medium Priority").let { Triple(it.family, it.effort, it.priority) })
    val merged = ModelCatalog.group(options("swe-2-1-medium" to "SWE-2.1 Medium", "swe-2-1-priority" to "SWE-2.1 Priority")) { null }
    assertEquals(1, merged.size)
    assertTrue(merged[0].hasPriority)
    assertFalse(ModelCatalog.hasEmbeddedEfforts(merged[0]))
    assertEquals("swe-2-1-medium", merged[0].variants[0].id)

    val model = ConfigControl("model", "Model", "model", options = options("opus" to "Opus 5.5"), value = "opus")
    val fast = ConfigControl("fast", "Fast mode", "speed", type = "boolean", options = options("false" to "Off", "true" to "On"), value = "true")
    val approval = ConfigControl("approval", "Approval", "_permission_mode", options = options("ask" to "Manual", "full" to "Bypass"), value = "full")
    val speed = ConfigControl("speed", "Speed", "model_config", options = options("standard" to "Standard", "fast" to "Fast"), value = "standard")
    val ultrafast = ConfigControl("speed", "Speed", "model_config", options = options("standard" to "Standard", "ultrafast" to "Ultrafast"), value = "ultrafast")
    val agent = ConfigControl("agent", "Agent", null, options = options("default" to "Default", "reviewer" to "reviewer"), value = "default")

    assertTrue(ComposerControls.isFast(ultrafast))
    assertTrue(ComposerControls.fastOn(ultrafast))
    assertEquals("ultrafast", ComposerControls.fastValue(ultrafast, true))
    assertEquals("standard", ComposerControls.fastValue(ultrafast, false))

    val split = ComposerControls.split(listOf(model, fast, approval, agent)) { null }
    assertEquals(listOf("fast"), split.modelConfig.map { it.id })
    assertEquals(listOf("agent"), split.agent.map { it.id })
    assertEquals("agent", choices(listOf(model, fast, approval, agent)).agent?.id)
    assertEquals(listOf("model", "agent"), ModelSettings.catalogs(listOf(model, fast, approval, speed, ultrafast, agent))!!.map { it.control.id })
  }
}
