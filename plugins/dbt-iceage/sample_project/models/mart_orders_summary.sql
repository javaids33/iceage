{{
  config(
    materialized='table',
    schema='mart',
    target='mart.orders_summary'
  )
}}

SELECT
  order_date,
  status,
  COUNT(*) AS order_count,
  ROUND(SUM(amount_usd), 2) AS total_revenue_usd,
  ROUND(AVG(amount_usd), 2) AS avg_order_usd
FROM {{ ref('stg_orders') }}
WHERE status IN ('paid', 'shipped', 'pending')
GROUP BY order_date, status
ORDER BY order_date ASC, status ASC
