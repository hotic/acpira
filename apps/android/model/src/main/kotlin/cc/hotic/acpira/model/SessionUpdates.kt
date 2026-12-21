package cc.hotic.acpira.model

import kotlinx.serialization.ExperimentalSerializationApi
import kotlinx.serialization.KSerializer
import kotlinx.serialization.KeepGeneratedSerializer
import kotlinx.serialization.Serializable
import kotlinx.serialization.SerializationException
import kotlinx.serialization.Transient
import kotlinx.serialization.descriptors.PrimitiveKind
import kotlinx.serialization.descriptors.PrimitiveSerialDescriptor
import kotlinx.serialization.descriptors.SerialDescriptor
import kotlinx.serialization.encoding.Decoder
import kotlinx.serialization.encoding.Encoder
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonDecoder
import kotlinx.serialization.json.JsonEncoder
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.add
import kotlinx.serialization.json.buildJsonArray
import kotlinx.serialization.json.int
import kotlinx.serialization.json.jsonPrimitive

private val jsonNumber = Regex("""-?(?:0|[1-9][0-9]*)(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?""")
private val maxIndex = Int.MAX_VALUE.toBigDecimal()

private fun exactIndex(number: String): Int? {
  if (!jsonNumber.matches(number)) return null
  val decimal = number.toBigDecimalOrNull() ?: return null
  if (decimal.signum() < 0 || decimal > maxIndex) return null
  return try { decimal.intValueExact() } catch (_: ArithmeticException) { null }
}

/**
 * The changes since the session view the page was sent last (sessionPatch.ts): keep `turns[0 until keep]` of the view
 * at rev `base` and append `turns`; with `keepBlocks`, `turns[0]` is the head of turn `keep` (its blocks empty) and that
 * turn's blocks are the base turn's first `keepBlocks` followed by `blocks`. Text deltas update the last kept block.
 * `view` is the whole view but its turns.
 */
@OptIn(ExperimentalSerializationApi::class)
@KeepGeneratedSerializer
@Serializable(with = SessionPatch.S::class)
data class SessionPatch(
  val id: String,
  val base: Long,
  val view: SessionView,
  val keep: Int,
  val turns: List<Turn> = emptyList(),
  val keepBlocks: Int? = null,
  val blocks: List<AgentBlock>? = null,
  val textAppend: String? = null,
  val textStreaming: TextStreamingDelta? = null,
  val textEndedAt: Long? = null,
  @Transient val malformedDelta: Boolean = false,
) {
  object S : KSerializer<SessionPatch> by generatedSerializer() {
    override fun deserialize(decoder: Decoder): SessionPatch {
      val input = decoder as JsonDecoder
      val obj = input.decodeJsonElement() as? JsonObject ?: throw SerializationException("Expected session patch object")
      // The wire distinguishes missing delta fields from explicit null, unlike Kotlin's nullable fields.
      val malformed = obj["textAppend"]?.let { (it as? JsonPrimitive)?.isString != true } == true ||
        obj["textStreaming"] == JsonNull ||
        obj["textEndedAt"]?.let { it == JsonNull || (it as? JsonPrimitive)?.isString != false } == true
      val keep = obj["keepBlocks"]
      val fields = if (keep == null) obj else {
        val number = (keep as? JsonPrimitive)?.takeUnless { it.isString }?.content
          ?: throw SerializationException("Invalid keepBlocks")
        val index = number.toIntOrNull()
        if (index != null && index >= 0 && (number == "0" || number[0] in '1'..'9' && number.all { it in '0'..'9' })) obj else {
          // JSON numbers have no separate integer type. Normalize decimal and exponent spellings for Kotlin's Int.
          val exact = exactIndex(number) ?: throw SerializationException("Invalid keepBlocks")
          JsonObject(obj + ("keepBlocks" to JsonPrimitive(exact)))
        }
      }
      val patch = input.json.decodeFromJsonElement(generatedSerializer(), fields)
      return if (malformed) patch.copy(malformedDelta = true) else patch
    }
  }
}

/**
 * The changes since the observed subagent transcript sent last (`sessionPatch.ts` `SubagentPatch`).
 * Shares turn/block/text-delta semantics with [SessionPatch]; on mismatch the caller re-sends `observeSubagent`.
 */
@OptIn(ExperimentalSerializationApi::class)
@KeepGeneratedSerializer
@Serializable(with = SubagentPatch.S::class)
data class SubagentPatch(
  val sessionId: String,
  val subagentId: String,
  val base: Long,
  val rev: Long,
  val running: Boolean,
  val keep: Int,
  val turns: List<Turn> = emptyList(),
  val keepBlocks: Int? = null,
  val blocks: List<AgentBlock>? = null,
  val textAppend: String? = null,
  val textStreaming: TextStreamingDelta? = null,
  val textEndedAt: Long? = null,
  @Transient val malformedDelta: Boolean = false,
) {
  object S : KSerializer<SubagentPatch> by generatedSerializer() {
    override fun deserialize(decoder: Decoder): SubagentPatch {
      val input = decoder as JsonDecoder
      val obj = input.decodeJsonElement() as? JsonObject ?: throw SerializationException("Expected subagent patch object")
      val malformed = obj["textAppend"]?.let { (it as? JsonPrimitive)?.isString != true } == true ||
        obj["textStreaming"] == JsonNull ||
        obj["textEndedAt"]?.let { it == JsonNull || (it as? JsonPrimitive)?.isString != false } == true
      val keep = obj["keepBlocks"]
      val fields = if (keep == null) obj else {
        val number = (keep as? JsonPrimitive)?.takeUnless { it.isString }?.content
          ?: throw SerializationException("Invalid keepBlocks")
        val index = number.toIntOrNull()
        if (index != null && index >= 0 && (number == "0" || number[0] in '1'..'9' && number.all { it in '0'..'9' })) obj else {
          val exact = exactIndex(number) ?: throw SerializationException("Invalid keepBlocks")
          JsonObject(obj + ("keepBlocks" to JsonPrimitive(exact)))
        }
      }
      val patch = input.json.decodeFromJsonElement(generatedSerializer(), fields)
      return if (malformed) patch.copy(malformedDelta = true) else patch
    }
  }
}

/** True starts streaming, false removes the field, and `sealed` sets it to explicit false. */
@Serializable(with = TextStreamingDelta.S::class)
enum class TextStreamingDelta(val streaming: Boolean?, private val wire: JsonPrimitive) {
  Start(true, JsonPrimitive(true)),
  Remove(null, JsonPrimitive(false)),
  Seal(false, JsonPrimitive("sealed"));

  object S : KSerializer<TextStreamingDelta> {
    override val descriptor = PrimitiveSerialDescriptor("TextStreamingDelta", PrimitiveKind.STRING)

    override fun deserialize(decoder: Decoder): TextStreamingDelta {
      val value = (decoder as JsonDecoder).decodeJsonElement()
      return entries.firstOrNull { it.wire == value }
        ?: throw SerializationException("Invalid textStreaming delta")
    }

    override fun serialize(encoder: Encoder, value: TextStreamingDelta) =
      (encoder as JsonEncoder).encodeJsonElement(value.wire)
  }
}

/**
 * One answer to loadEarlier (sessionWindow.ts SessionEarlier): the part right ahead of what the page holds. `from` is
 * the window the chunk was cut for, so it applies only while the page's view of `id` still starts there. `blocks` go
 * ahead of the blocks of the held `turns[0]` (the cut turn), then `turns` ahead of the held turns; `earlier` is what is
 * still left out, absent once the view is whole
 */
@Serializable
data class SessionEarlier(
  val id: String,
  val from: ViewEarlier = ViewEarlier(),
  val turns: List<Turn> = emptyList(),
  val blocks: List<AgentBlock>? = null,
  val earlier: ViewEarlier? = null,
)

/**
 * The session list as runs over the list the phone holds (protocol.ts SessionsPatch, acpira-shared sessions_patch.rs).
 * The engine sends it instead of the whole list once `ready` said `listPatches`
 */
@Serializable
data class SessionsPatch(
  /** The list revision the patch applies to and the one it makes: a whole list is 0, each patch one more */
  val base: Int,
  val rev: Int,
  /** Length of the list the patch applies to */
  val size: Int,
  val runs: List<Run> = emptyList(),
) {
  /** One run of the new list: entries copied from the held list (`[from, count]` on the wire), or a new or changed entry */
  @Serializable(with = Run.S::class)
  sealed interface Run {
    data class Keep(val from: Int, val count: Int) : Run
    data class Entry(val summary: SessionSummary) : Run

    object S : KSerializer<Run> {
      override val descriptor: SerialDescriptor = PrimitiveSerialDescriptor("SessionsPatchRun", PrimitiveKind.STRING)
      override fun deserialize(decoder: Decoder): Run {
        val input = decoder as JsonDecoder
        return when (val e = input.decodeJsonElement()) {
          is JsonArray -> {
            require(e.size == 2) { "a kept run is [from, count]" }
            Keep(e[0].jsonPrimitive.int, e[1].jsonPrimitive.int)
          }
          else -> Entry(input.json.decodeFromJsonElement(SessionSummary.serializer(), e))
        }
      }
      override fun serialize(encoder: Encoder, value: Run) {
        val output = encoder as JsonEncoder
        output.encodeJsonElement(when (value) {
          is Keep -> buildJsonArray { add(value.from); add(value.count) }
          is Entry -> output.json.encodeToJsonElement(SessionSummary.serializer(), value.summary)
        })
      }
    }
  }

  /** `held` (at revision `heldRev`) with the patch applied; null when it does not fit (then ask for the whole list) */
  fun apply(held: List<SessionSummary>, heldRev: Int): List<SessionSummary>? {
    if (heldRev != base || held.size != size) return null
    val out = ArrayList<SessionSummary>(size)
    for (run in runs) when (run) {
      is Run.Keep -> {
        if (run.from < 0 || run.count < 0 || run.from > held.size - run.count) return null
        out.addAll(held.subList(run.from, run.from + run.count))
      }
      is Run.Entry -> out.add(run.summary)
    }
    return out
  }
}
