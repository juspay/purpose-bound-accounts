Feature: Deposit refunds in the admin UI

  Scenario: A partial deposit refund from the deposit's page shows in its history
    Given a "health" account exists for holder "dr-ui-ann-01" with origin IFSC "HDFC0047001" and account number "9047001001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I open the newest deposit of the PB account
    Then the page shows a Refund deposit button
    And the page shows ₹50.00 left to refund
    When I refund 2000 paisa of that deposit from the admin
    Then the deposit page lists 1 refund
    And the page shows ₹30.00 left to refund
    And the page shows a Refund deposit button
    And the PB account page shows available self as "30.00"

  Scenario: A pending deposit refund is posted from its page
    Given a "health" account exists for holder "dr-ui-bea-01" with origin IFSC "HDFC0047002" and account number "9047002001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I open the newest deposit of the PB account
    And I open the refund form for that deposit
    And I select "Hold as pending" mode
    And I enter 2000 as the refund amount paisa
    And I submit the deposit refund form
    And I open the newest refund of that deposit
    Then the transaction detail should show type "Deposit refund"
    And the transaction detail status should be "pending"
    And the page shows "Refund of deposit"
    When I click the Post button
    Then the transaction detail status should be "posted"
    And the PB account page shows available self as "30.00"

  Scenario: A pending deposit refund is voided from its page
    Given a "health" account exists for holder "dr-ui-cid-01" with origin IFSC "HDFC0047003" and account number "9047003001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I open the newest deposit of the PB account
    And I open the refund form for that deposit
    And I select "Hold as pending" mode
    And I enter 2000 as the refund amount paisa
    And I submit the deposit refund form
    And I open the newest refund of that deposit
    And I click the Void button
    Then the transaction detail status should be "voided"
    And the deposit page lists 1 refund
    And the page shows ₹50.00 left to refund
    And the PB account page shows available self as "50.00"

  Scenario: No deposit refund button on the PB-side leg of a transfer
    Given a normal account exists for holder "dr-ui-dov-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "dr-ui-dov-01" with origin IFSC "HDFC0047004" and account number "9047004001"
    When I transfer 3000 paisa from the normal account to the PB account
    And I open the newest deposit of the PB account
    Then the transaction detail should show type "Deposit"
    And the page does not show a Refund deposit button

  Scenario: A pending deposit gets its deposit refund button once posted
    Given a "health" account exists for holder "dr-ui-eli-01" with origin IFSC "HDFC0047005" and account number "9047005001"
    And the account has a pending deposit of 5000 in the self-pool
    When I view that pending deposit's detail page
    Then the page does not show a Refund deposit button
    When I click the Post button
    Then the transaction detail status should be "posted"
    And the page shows a Refund deposit button

  Scenario: An over-amount deposit refund shows the error; a fully refunded deposit has no deposit refund button
    Given a "health" account exists for holder "dr-ui-fox-01" with origin IFSC "HDFC0047006" and account number "9047006001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I open the newest deposit of the PB account
    And I refund 6000 paisa of that deposit from the admin
    Then the refund form shows an error containing "Refund amount invalid"
    When I refund 2000 paisa of that deposit from the admin
    And I refund 3000 paisa of that deposit from the admin
    Then the deposit page lists 2 refunds
    And the page shows ₹0.00 left to refund
    And the page does not show a Refund deposit button
    When I open the refund form for that deposit
    Then the deposit refund page says nothing is left to refund, in place of the form

  Scenario: A pending deposit refund posted from the deposit's list returns to the deposit's page
    Given a "health" account exists for holder "dr-ui-gil-01" with origin IFSC "HDFC0047007" and account number "9047007001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I open the newest deposit of the PB account
    And I open the refund form for that deposit
    And I select "Hold as pending" mode
    And I enter 2000 as the refund amount paisa
    And I submit the deposit refund form
    And I post the pending refund listed on the deposit
    Then I am back on the deposit's page
    And the refund listed on the deposit is "posted"

  Scenario: A Post from the deposit refund list that fails shows why on the deposit's page
    Given a "health" account exists for holder "dr-ui-hux-01" with origin IFSC "HDFC0047008" and account number "9047008001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I open the newest deposit of the PB account
    And I open the refund form for that deposit
    And I select "Hold as pending" mode
    And I enter 2000 as the refund amount paisa
    And I submit the deposit refund form
    And the listed pending deposit refund is voided behind the deposit's page, and I post it from that page
    Then I am back on the deposit's page
    And the page shows the action error "Post failed" with "not in pending state"
    And the refund listed on the deposit is "voided"

  Scenario: A refused deposit refund form keeps what the operator entered
    Given a "health" account exists for holder "dr-ui-ivy-01" with origin IFSC "HDFC0047009" and account number "9047009001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I open the newest deposit of the PB account
    And I open the refund form for that deposit
    And I select "Hold as pending" mode
    And I fill the refund form with amount 6000, description "kept after an error" and timeout "90"
    And I submit the form, expecting a refusal
    Then the refund form shows an error containing "Refund amount invalid"
    And the refund form keeps amount 6000, description "kept after an error", timeout "90" and "Hold as pending" selected
    And the deposit page lists 0 refunds

  Scenario: A deposit refund timeout that is not a number is refused on the form
    Given a "health" account exists for holder "dr-ui-jen-01" with origin IFSC "HDFC0047010" and account number "9047010001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I open the newest deposit of the PB account
    And I open the refund form for that deposit
    And I select "Hold as pending" mode
    And I fill the refund form with amount 2000, description "" and timeout "soon"
    And I submit the form, expecting a refusal
    Then the refund form shows an error containing "Timeout must be a whole number of seconds"
    And the refund form keeps amount 2000, description "", timeout "soon" and "Hold as pending" selected
    And the deposit page lists 0 refunds
