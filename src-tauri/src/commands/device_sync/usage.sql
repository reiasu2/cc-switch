-- 使用 CC Switch 的明细和已折叠的历史日汇总。只输出使用量。
WITH filtered AS (
 SELECT date(l.created_at,'unixepoch','+8 hours') AS day, l.app_type AS app,
        coalesce(nullif(l.pricing_model,''),l.model) AS model,
        l.input_tokens AS inp, l.output_tokens AS outp, l.cache_read_tokens AS cached,
        l.cache_creation_tokens AS written, l.input_token_semantics AS semantics,
        1 AS requests, (l.status_code BETWEEN 200 AND 299) AS success, CAST(l.total_cost_usd AS REAL) AS cost,
        strftime('%H',l.created_at,'unixepoch','+8 hours') AS hour,
        coalesce(l.data_source,'proxy')='proxy' AS direct,l.latency_ms AS ms,l.first_token_ms AS ft
 FROM proxy_request_logs l
 WHERE CASE WHEN l.data_source IN ('session_log','codex_session','gemini_session','opencode_session')
 THEN NOT EXISTS (
    SELECT 1 FROM proxy_request_logs p
    WHERE p.created_at BETWEEN l.created_at - 600 AND l.created_at + 600
      AND coalesce(p.data_source,'proxy')='proxy' AND p.status_code BETWEEN 200 AND 299
      AND (p.app_type=l.app_type OR (p.app_type='claude-desktop' AND l.app_type='claude'))
      AND p.input_tokens=l.input_tokens AND p.output_tokens=l.output_tokens AND p.cache_read_tokens=l.cache_read_tokens
      AND (p.cache_creation_tokens=l.cache_creation_tokens
           OR (l.cache_creation_tokens=0 AND l.data_source IN ('codex_session','gemini_session','opencode_session'))
           OR (p.cache_creation_tokens=0 AND p.input_token_semantics=0 AND l.data_source='codex_session'))
      AND (lower(trim(p.model))='unknown' OR lower(trim(l.model))='unknown'
           OR (length(trim(l.model))>0 AND lower(replace(trim(l.model),rtrim(trim(l.model),replace(trim(l.model),'/','')),'')) IN (
                lower(replace(trim(p.model),rtrim(trim(p.model),replace(trim(p.model),'/','')),'')),
                CASE WHEN ((l.app_type='codex' AND l.data_source='codex_session') OR
                  (l.app_type='claude' AND l.data_source='session_log' AND p.request_id NOT LIKE 'session:%'))
                  THEN lower(replace(trim(p.request_model),rtrim(trim(p.request_model),replace(trim(p.request_model),'/','')),'')) END
           )))
 ) ELSE 1 END
 UNION ALL
 SELECT date,app_type,coalesce(nullif(pricing_model,''),model),input_tokens,output_tokens,cache_read_tokens,cache_creation_tokens,
        input_token_semantics,request_count,success_count,CAST(total_cost_usd AS REAL),'',0,NULL,NULL
 FROM usage_daily_rollups
), normalized AS (
 SELECT day,hour,
   CASE WHEN app='claude-desktop' THEN 'claude'
        WHEN app IN ('codex','agy','claude','gemini','opencode','grokbuild','hermes','pi','mcode','copilot','openclaw','cursor','codebuddy','qoder','omp','kimi','dsh','zcode','workbuddy') THEN app
        ELSE 'other' END AS product,
   CASE WHEN length(trim(model)) BETWEEN 1 AND 192 AND instr(model,'://')=0 AND instr(model,'?')=0
          AND instr(model,'@')=0 AND instr(model,char(92))=0 AND instr(model,char(10))=0
        THEN trim(model) ELSE 'unknown' END AS engine,
   requests,success,cost,outp,cached,written,direct,ms,ft,
   CASE WHEN app IN ('codex','gemini','grokbuild','agy') AND semantics=1 AND inp>=cached+written THEN inp-cached-written
        WHEN app IN ('codex','gemini','grokbuild','agy') AND semantics=0 AND inp>=cached THEN inp-cached
        ELSE inp END AS fresh,
   (direct AND success AND ft>=0 AND outp>=100 AND ms-ft>=100 AND outp*1000<=10000*(ms-ft)) AS exact_speed,
   (NOT direct AND success AND outp>=200 AND ms>=1000 AND outp*1000<=10000*ms) AS estimated_speed
 FROM filtered WHERE day IS NOT NULL
), ticks AS (
 SELECT day,hour,product,engine,direct,max(ft,0) AS first_ms,
   sum(requests) AS n,sum(success) AS ok,sum(fresh) AS fresh,sum(outp) AS generated,
   sum(cached) AS hit,sum(written) AS fill,sum(cost) AS cost,
   sum(CASE WHEN exact_speed THEN outp ELSE 0 END) AS so,
   sum(CASE WHEN exact_speed THEN ms-ft ELSE 0 END) AS sg,
   sum(CASE WHEN estimated_speed THEN outp ELSE 0 END) AS eo,
   sum(CASE WHEN estimated_speed THEN ms ELSE 0 END) AS eg
 FROM normalized GROUP BY 1,2,3,4,5,6
)
SELECT json_object('d',day,'h',hour,'a',product,'m',engine,'n',sum(n),'ok',sum(ok),
   'i',sum(fresh),'o',sum(generated),'r',sum(hit),'w',sum(fill),'usd',round(sum(cost),8),
   'so',sum(so),'sg',sum(sg),'eo',sum(eo),'eg',sum(eg),
   'ft',json_group_array(json_array(first_ms,ok)) FILTER (WHERE direct AND first_ms IS NOT NULL AND ok>0),
   'ef',json_group_array(json_array(first_ms,ok)) FILTER (WHERE NOT direct AND first_ms IS NOT NULL AND ok>0))
FROM ticks GROUP BY day,hour,product,engine ORDER BY day,hour,product,engine;
